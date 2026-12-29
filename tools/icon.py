"""Makes the program's icon from the drawings in crates/client/assets.

usage: icon.py <chrome.exe or msedge.exe>

Needs Pillow. The browser is only used to turn the drawings into pixels.
"""

import io
import pathlib
import subprocess
import sys
import tempfile

from PIL import Image

ASSETS = pathlib.Path(__file__).resolve().parent.parent / "crates/client/assets"


def draw(size):
    """At eight times the size first, as that gives smoother edges."""
    name = "../ui/logo.svg" if size >= 40 else "logo-small.svg"
    big = size * (8 if size < 128 else 4)
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as folder:
        folder = pathlib.Path(folder)
        page = folder / "page.html"
        source = (ASSETS / name).resolve().as_uri()
        style = "margin:0;overflow:hidden"
        page.write_text(f'<body style="{style}"><img src="{source}" width="{big}" height="{big}" style="display:block">')
        subprocess.run(
            [sys.argv[1], "--headless=new", f"--user-data-dir={folder / 'profile'}", "--hide-scrollbars",
             "--force-device-scale-factor=1", "--default-background-color=00000000",
             f"--window-size={max(big, 600)},{max(big, 600)}", f"--screenshot={folder / 'out.png'}", page.as_uri()],
            check=True, capture_output=True, timeout=60)
        picture = Image.open(io.BytesIO((folder / "out.png").read_bytes())).convert("RGBA")
    return picture.crop((0, 0, big, big)).resize((size, size), Image.Resampling.BOX)


pictures = [draw(size) for size in (256, 128, 64, 48, 32, 24, 16)]
pictures[0].save(ASSETS / "icon.png", optimize=True)
pictures[0].save(ASSETS / "icon.ico", sizes=[p.size for p in pictures], append_images=pictures[1:])
