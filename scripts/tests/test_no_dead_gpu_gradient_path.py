"""Static guard: the dead GPU gradient path stays deleted (SCROLL-LAG-2 A2a).

Why this file exists: from January to August 2026 the renderer carried a GPU
gradient path behind `RUSTKIT_GPU_GRADIENTS`. `draw_*_gradient` pushed each
gradient to a queue that nothing drained, so turning the flag on silently
deleted every gradient on the page (4c1fc4476, the 2026-08-08 warning audit,
docs/MACOS_PR133_GPU_GRADIENTS_DISARM_R1_2026-08-08.md). The flag was then
forced off, but the queues, the separate gradient pass, the inline-only
route and the shader stayed in the tree as dead code.

A2 (docs/diagnostics/2026-12-11/GRADIENT_DRAW_PATH.md) gives gradients one
in-order draw path. Its first step deletes the dead one, and this guard keeps
a second gradient route (a queue, a flag, a separate pass) from coming back
next to it.

Run: python3 scripts/tests/test_no_dead_gpu_gradient_path.py
(the batch gate's script-guard stage runs every scripts/tests/test_*.py).
"""
import os
import pathlib
import re

REPO = pathlib.Path(__file__).resolve().parents[2]
RENDERER = REPO / "crates" / "rustkit-renderer" / "src"

# Each name belonged only to the dead path.
DEAD = [
    "RUSTKIT_GPU_GRADIENTS",
    "gpu_gradients_enabled",
    "gradient_queue",
    "QueuedLinearGradient",
    "QueuedRadialGradient",
    "QueuedConicGradient",
    "execute_with_gpu_gradients",
    "flush_batches_for_gradient",
    "render_gpu_gradient_inline",
    "render_linear_gradient_gpu",
    "render_radial_gradient_gpu",
    "render_conic_gradient_gpu",
    "GradientPipeline",
    "create_gradient_pipeline",
    "gradient_pipeline",
]


def rust_sources():
    return sorted(RENDERER.rglob("*.rs"))


def test_no_dead_gpu_gradient_names():
    pattern = re.compile(r"\b(" + "|".join(map(re.escape, DEAD)) + r")\b")
    hits = []
    for path in rust_sources():
        for n, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            m = pattern.search(line)
            if m:
                hits.append(f"{path.relative_to(REPO)}:{n}: {m.group(1)}")
    assert not hits, "dead GPU gradient path is back:\n" + "\n".join(hits)


def test_no_gradient_shader():
    shader = RENDERER / "shaders" / "gradient.wgsl"
    assert not shader.exists(), f"{shader.relative_to(REPO)} is the dead path's shader"
    for path in rust_sources():
        assert "gradient.wgsl" not in path.read_text(encoding="utf-8"), path


if __name__ == "__main__":
    os.chdir(REPO)
    for name, fn in sorted(globals().items()):
        if name.startswith("test_") and callable(fn):
            fn()
            print(f"ok  {name}")
    print("PASS: the dead GPU gradient path stays deleted")
