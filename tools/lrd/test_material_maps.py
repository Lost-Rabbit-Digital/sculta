"""python tools/lrd/test_material_maps.py (needs Pillow, not MaterialCraft)"""

import tempfile
import unittest
from pathlib import Path

from PIL import Image

from material_maps import pack


class Pack(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.dir = Path(folder.name)

    def map(self, name, usage, value=0):
        Image.new("L", (4, 4), value).save(self.dir / f"{name}.png")
        return {"file": f"{name}.png", "identifier": name, "usage": usage}

    def orm(self):
        with Image.open(self.dir / "orm.png") as image:
            return image.getpixel((1, 1))

    def test_maps_are_found_by_usage(self):
        maps = [
            self.map("base_color", "baseColor"),
            self.map("Surface_Normals", "normal"),
            self.map("ambient_occlusion", "ambientOcclusion", 40),
            self.map("rough", "roughness", 90),
            self.map("metalness", "metallic", 200),
        ]
        written, warnings = pack(self.dir, maps)
        self.assertEqual(written, ["basecolor.png", "normal.png", "orm.png"])
        self.assertEqual(warnings, [])
        self.assertEqual(self.orm(), (40, 90, 200))
        self.assertTrue(all((self.dir / name).exists() for name in written))

    def test_names_sculta_knows_are_kept(self):
        written, _ = pack(self.dir, [self.map("wall_albedo", "baseColor"), self.map("wall_Normal", "normal")])
        self.assertEqual(written, ["wall_albedo.png", "wall_Normal.png"])

    def test_a_missing_map_is_reported(self):
        _, warnings = pack(self.dir, [self.map("roughness", "roughness", 90)])
        self.assertIn("no ambient occlusion output in the graph", warnings)
        self.assertEqual(len(warnings), 4)
        self.assertEqual(self.orm(), (255, 90, 0))

    def test_16_bit_maps_keep_their_values(self):
        for value, want in ((0, 0), (32767, 127), (32896, 128), (65535, 255)):
            Image.new("I;16", (4, 4), value).save(self.dir / "rough.png")
            pack(self.dir, [{"file": "rough.png", "identifier": "rough", "usage": "roughness"}])
            self.assertEqual(self.orm()[1], want)

    def test_no_pbr_outputs_fails(self):
        with self.assertRaisesRegex(SystemExit, r"no PBR outputs.*height \(height\)"):
            pack(self.dir, [self.map("height", "height")])

    def test_two_of_a_kind_fail(self):
        with self.assertRaisesRegex(SystemExit, "several roughness"):
            pack(self.dir, [self.map("a", "roughness"), self.map("b", "roughness")])
        self.map("old_orm", "")
        with self.assertRaisesRegex(SystemExit, "old_orm.png"):
            pack(self.dir, [self.map("a", "roughness")])


if __name__ == "__main__":
    unittest.main()
