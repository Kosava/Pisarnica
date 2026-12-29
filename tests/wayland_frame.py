"""Run python3 tests/wayland_frame.py [path-to-pisarnica] in a Wayland session."""
import os
import re
import subprocess
import sys
import tempfile


def check_geometry(lines):
    geometry = before = None
    restoring = restored = False
    for line in lines:
        size = re.search(r"xdg_surface[@#]\d+\.set_window_geometry\(([^)]+)\)", line)
        if size:
            geometry = tuple(map(int, size[1].split(",")))
        mode = re.search(r"zxdg_toplevel_decoration_v1[@#]\d+\.set_mode\(([12])\)", line)
        if mode and mode[1] == "1":
            before = geometry
            restoring = True
        elif mode and restoring:
            restored = True
            restoring = False
        if restored and geometry != before:
            raise RuntimeError(f"Promena geometrije pri vraćanju okvira: {before} -> {geometry}")
    if not restored or restoring or not before or before[:2] != (0, 0):
        raise RuntimeError("Nema potpunog zahteva za vraćanje okvira sa početkom u (0, 0).")
    return geometry


def run(binary):
    if not os.getenv("WAYLAND_DISPLAY"):
        raise SystemExit("Za proveru je potrebna Wayland sesija.")
    print("Sakrij dekoracije iz menija prozora, klikni View → Restore Window Decorations, "
          "pa zatvori Pisarnicu bez promene veličine prozora.", flush=True)
    with tempfile.TemporaryDirectory() as tmp:
        env = dict(os.environ, WAYLAND_DEBUG="client", XDG_STATE_HOME=tmp, XDG_CONFIG_HOME=tmp)
        env.pop("DISPLAY", None)
        with subprocess.Popen([binary], env=env, stderr=subprocess.PIPE, text=True,
                              errors="replace") as app:
            # Drain stderr even on failure. Keep only geometry and mode records.
            trace = [line for line in app.stderr if ".set_window_geometry(" in line
                     or "zxdg_toplevel_decoration_v1" in line and ".set_mode(" in line]
        if app.returncode:
            raise SystemExit(app.returncode)
        print("Geometrija je ostala ista", check_geometry(trace))


if __name__ == "__main__":
    run(sys.argv[1] if len(sys.argv) > 1 else "pisarnica")
