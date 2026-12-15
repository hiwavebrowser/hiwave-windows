#!/usr/bin/env python3
"""The real-window driver reads screen captures as sRGB (tools/real_window/driver.py open_srgb).

`screencapture` tags its PNG with the display's ICC profile. Aftermath's display ran a non-sRGB profile, and the
driver's bare `.convert("RGB")` kept display-space values, so every exact-colour check counted zero (batch 158's
validation: 51 FAILs there, 1 on the MacBook). A frame encoded in Display P3 with its profile embedded must read
back as the sRGB colours the page painted.

Needs Pillow (ImageCms) and macOS's Display P3 profile: it runs in the Mac gate's scripts stage and skips elsewhere.
Run: python3 scripts/tests/test_real_window_srgb.py
"""
import io
import pathlib
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[2] / "tools" / "real_window"))
P3 = pathlib.Path("/System/Library/ColorSync/Profiles/Display P3.icc")
try:
    from PIL import Image, ImageCms
except ImportError:
    Image = None


@unittest.skipIf(Image is None or not P3.exists(), "needs Pillow and macOS's Display P3 profile")
class Srgb(unittest.TestCase):
    def test_a_display_p3_capture_reads_back_as_the_srgb_colours(self):
        import driver
        srgb = ImageCms.createProfile("sRGB")
        p3 = ImageCms.ImageCmsProfile(str(P3))
        page = Image.new("RGB", (30, 10))
        for x, c in ((0, (255, 0, 0)), (10, (0, 255, 0)), (20, (0, 0, 255))):
            page.paste(c, (x, 0, x + 10, 10))
        shot = ImageCms.profileToProfile(page, srgb, p3, outputMode="RGB")      # what the display's capture holds
        self.assertNotEqual(shot.getpixel((5, 5)), (255, 0, 0))                    # display-space values differ
        with tempfile.TemporaryDirectory() as d:
            path = pathlib.Path(d) / "shot.png"
            shot.save(path, icc_profile=p3.tobytes())
            counts, size = driver.count_colours(path, [(255, 0, 0), (0, 255, 0), (0, 0, 255)], tolerance=8)
            self.assertEqual(size, (30, 10))
            self.assertEqual(counts, {(255, 0, 0): 100, (0, 255, 0): 100, (0, 0, 255): 100})
            # the old reading (a bare convert, the profile ignored) sees display-space values: no pure red
            raw = Image.open(path).convert("RGB")
            self.assertGreater(max(abs(a - b) for a, b in zip(raw.getpixel((5, 5)), (255, 0, 0))), 8)


if __name__ == "__main__":
    unittest.main()
