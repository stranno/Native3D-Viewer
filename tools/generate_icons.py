"""Regenerate checked-in icons (optional: pip install pillow cairosvg).
Normal Rust builds consume the ready-made ICO/PNG assets; no Python needed.
"""
from pathlib import Path
from io import BytesIO
import re
import struct
import xml.etree.ElementTree as ET
import cairosvg
from PIL import Image

ROOT = Path(__file__).resolve().parents[1]
ASSETS = ROOT / "assets" / "icons"
SIZES = (16, 20, 24, 32, 40, 48, 64, 128, 256)
NS = "http://www.w3.org/2000/svg"
ET.register_namespace("", NS)
EXT = re.findall(r'"([a-z0-9]+)"', (ROOT / 'src/file_types.rs').read_text())
COLORS = {'3mf':'#377fae', 'stl':'#318d7b', 'obj':'#b87936', 'step':'#8871b2', 'stp':'#8871b2',
          'ply':'#337f92', 'glb':'#426cb1', 'gltf':'#426cb1', 'fbx':'#9563a8', '3ds':'#a66e42',
          'dae':'#67864d', 'off':'#657a94', 'blend':'#b96c2d'}


def raster(svg, size):
    return Image.open(BytesIO(cairosvg.svg2png(bytestring=svg, output_width=size, output_height=size))).convert('RGBA')


def ico(path, images):
    # PNG payloads are supported by modern Windows; classic 32-bit DIBs for
    # small icons also work with older icon readers and resource compilers.
    entries, payloads = [], []
    offset = 6 + 16 * len(images)
    for size, img in images:
        if size <= 48:
            flipped = img.transpose(Image.Transpose.FLIP_TOP_BOTTOM)
            pixels = flipped.tobytes('raw', 'BGRA')
            stride = ((size + 31) // 32) * 4
            mask = bytearray(stride * size)
            for y in range(size):
                for x in range(size):
                    if flipped.getpixel((x,y))[3] == 0:
                        mask[y*stride+x//8] |= 0x80 >> (x%8)
            data = struct.pack('<IiiHHIIiiII',40,size,size*2,1,32,0,len(pixels),0,0,0,0) + pixels + mask
        else:
            buf = BytesIO(); img.save(buf, format='PNG', optimize=True); data = buf.getvalue()
        dim = size % 256
        entries.append(struct.pack('<BBBBHHII',dim,dim,0,0,1,32,len(data),offset))
        payloads.append(data); offset += len(data)
    path.write_bytes(struct.pack('<HHH',0,1,len(images)) + b''.join(entries) + b''.join(payloads))


def file_svg(ext):
    tree = ET.fromstring((ASSETS / 'file-template.svg').read_bytes())
    tree.set('font-family', 'DejaVu Sans, sans-serif')
    tree.attrib.pop('data-d-component', None)
    tree.attrib.pop('style', None)
    tree.attrib.pop('width', None)
    tree.set('viewBox', '0 0 100 115')
    for item in tree.iter():
        if item.get('fill') == '#377fae': item.set('fill', COLORS.get(ext, '#546b86'))
        if item.tag == '{%s}text' % NS:
            item.text = ext.upper()
            item.set('font-size', str(min(15, 80 / max(len(ext), 1))))
    return ET.tostring(tree, encoding='utf-8')


def main():
    app = (ASSETS / 'app.svg').read_bytes()
    ico(ASSETS/'app.ico', [(s,raster(app,s)) for s in SIZES])
    raster(app, 128).save(ASSETS/'app.png', optimize=True)
    for ext in EXT:
        source = file_svg(ext)
        ico(ASSETS/f'{ext}.ico', [(s,raster(source,s)) for s in SIZES])

if __name__ == '__main__': main()
