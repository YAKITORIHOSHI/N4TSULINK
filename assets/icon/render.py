#!/usr/bin/env python3
"""Makes the PNG files and icon.ico again after a change to the drawings.

Needs Google Chrome and Pillow.
"""

import subprocess
import tempfile
from pathlib import Path

from PIL import Image

HERE = Path(__file__).resolve().parent


def draw(name: str, size: int) -> Image.Image:
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as folder:
        page = Path(folder, "page.html")
        shot = Path(folder, "shot.png")
        drawing = (HERE / f"{name}.svg").as_uri()
        page.write_text(
            "<style>*{margin:0}img{display:block}</style>"
            f'<img src="{drawing}" width="{size}" height="{size}">'
        )
        subprocess.run(
            [
                "google-chrome",
                "--headless=new",
                f"--user-data-dir={folder}/profile",
                "--no-first-run",
                "--hide-scrollbars",
                "--default-background-color=00000000",
                "--window-size=1024,1024",
                f"--screenshot={shot}",
                page.as_uri(),
            ],
            check=True,
            capture_output=True,
        )
        return Image.open(shot).convert("RGBA").crop((0, 0, size, size))


tiny = [draw("tiny", 16)]
small = [draw("small", size) for size in (24, 32, 48)]
large = [draw("large", size) for size in (64, 128, 256)]
pictures = tiny + small + large
for picture in tiny + small + large[-1:]:
    picture.save(HERE / f"{picture.width}.png", optimize=True)
draw("small", 128).save(HERE / "window.png", optimize=True)
large[-1].save(
    HERE / "icon.ico",
    sizes=[picture.size for picture in pictures],
    append_images=pictures[:-1],
)
