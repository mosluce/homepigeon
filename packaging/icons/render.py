#!/usr/bin/env python3
"""Draws the committed icons from the SVG files. Needs macOS and Chrome:
python3 packaging/icons/render.py
"""
import pathlib, struct, subprocess, tempfile
from concurrent.futures import ThreadPoolExecutor

HERE = pathlib.Path(__file__).resolve().parent
CHROME = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"


def draw(job):
    svg, size, target = job
    with tempfile.TemporaryDirectory() as work:
        page = pathlib.Path(work, "page.html")
        page.write_text(
            '<body style="margin:0;height:100vh;overflow:hidden">'
            f'<img src="{(HERE / svg).as_uri()}" width={size} height={size}'
            f' style="position:absolute;left:{(max(size, 512) - size) // 2}px;top:{(max(size, 512) - size) // 2}px">'
        )
        # Chrome does not make windows as small as an icon, and sips only cuts
        # out the middle, so the icon is there.
        shot = pathlib.Path(work, "shot.png")
        side = max(size, 512)
        subprocess.run(
            [CHROME, "--headless=new", f"--user-data-dir={work}/chrome", "--allow-file-access-from-files",
             "--default-background-color=00000000", "--force-device-scale-factor=1",
             f"--window-size={side},{side}", f"--screenshot={shot}", page.as_uri()],
            check=True, capture_output=True, timeout=60)
        subprocess.run(["sips", "-c", str(size), str(size), str(shot), "--out", str(target)],
                       check=True, capture_output=True)


with tempfile.TemporaryDirectory() as work:
    work = pathlib.Path(work)
    iconset = work / "app.iconset"
    iconset.mkdir()
    jobs = [("pigeon.svg", 36, HERE / "tray-macos.png"), ("pigeon-attention.svg", 36, HERE / "tray-macos-attention.png"),
            ("app-windows.svg", 32, HERE / "tray-windows.png"),
            ("app-windows-attention.svg", 32, HERE / "tray-windows-attention.png")]
    for size in (16, 32, 128, 256, 512):
        jobs.append(("app-macos.svg", size, iconset / f"icon_{size}x{size}.png"))
        jobs.append(("app-macos.svg", size * 2, iconset / f"icon_{size}x{size}@2x.png"))
    sizes = (16, 24, 32, 48, 64, 256)
    jobs += [("app-windows.svg", size, work / f"{size}.png") for size in sizes]
    with ThreadPoolExecutor(4) as pool:
        list(pool.map(draw, jobs))
    subprocess.run(["iconutil", "-c", "icns", str(iconset), "-o", str(HERE / "homepigeon.icns")], check=True)
    images = [(work / f"{size}.png").read_bytes() for size in sizes]
    head, offset = struct.pack("<HHH", 0, 1, len(sizes)), 6 + 16 * len(sizes)
    for size, image in zip(sizes, images):
        head += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(image), offset)
        offset += len(image)
    (HERE / "homepigeon.ico").write_bytes(head + b"".join(images))
