"""python tools/lrd/test_references.py (needs Pillow; no network, no Sculta)"""

import io
import json
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from unittest import mock

import references


def jpeg(color, size=(600, 500)):
    from PIL import Image

    data = io.BytesIO()
    exif = Image.Exif()
    exif[0x010F] = "SecretCamera"
    Image.new("RGB", size, color).save(data, "JPEG", exif=exif)
    return data.getvalue()


def photo(n):
    return {"image": f"https://x.test/{n}.jpg", "page": f"https://x.test/page/{n}", "author": "A | B", "title": f"t{n}", "from": "Test"}


class Licences(unittest.TestCase):
    def test_openverse_keeps_only_cc0(self):
        rows = [{"url": f"https://x.test/{l}", "foreign_landing_url": l, "license": l, "source": "flickr"} for l in ("cc0", "pdm", "by", "by-sa")]
        self.assertEqual([r["page"] for r in references.parse_openverse({"results": rows})], ["cc0"])

    def test_inaturalist_checks_each_photo(self):
        def seen(*codes):
            return {"user": {"login": "u"}, "photos": [{"id": i, "license_code": c, "url": f"https://x.test/{i}/square.jpg"} for i, c in enumerate(codes)]}

        got = references.parse_inaturalist({"results": [seen("cc-by", "cc0", "cc0"), seen(None), seen("cc-by-nc")]})
        self.assertEqual([g["image"] for g in got], ["https://x.test/1/large.jpg"])

    def test_commons_checks_each_file(self):
        def page(licence, mime="image/jpeg"):
            return {"title": "File:W.jpg", "imageinfo": [{"url": "https://x.test/w", "descriptionurl": licence, "mime": mime, "extmetadata": {"License": {"value": licence}, "Artist": {"value": "<a href='#'>Jo</a>"}}}]}

        pages = {"1": page("cc0"), "2": page("cc-by-sa-4.0"), "3": page("cc0", "application/pdf")}
        got = references.parse_commons({"query": {"pages": pages}})
        self.assertEqual([(g["page"], g["author"], g["title"]) for g in got], [("cc0", "Jo", "W.jpg")])

    def test_only_https(self):
        with self.assertRaises(ValueError):
            references.get("http://x.test/a.jpg")


class Answers(unittest.TestCase):
    def test_a_busy_service_is_an_error_not_an_empty_result(self):
        with mock.patch.object(references, "get", lambda url: b'{"error": {"info": "too busy"}}'), self.assertRaisesRegex(OSError, "too busy"):
            references.commons("walrus", 4)


class Collecting(unittest.TestCase):
    def run_tool(self, *args):
        out, err = io.StringIO(), io.StringIO()
        with redirect_stdout(out), redirect_stderr(err):
            code = references.main([str(a) for a in args])
        return code, out.getvalue() + err.getvalue()

    def test_find_then_drop(self):
        pictures = {1: jpeg("red"), 2: jpeg("red"), 3: b"<html>", 4: jpeg("blue", (90, 90)), 5: jpeg("green")}

        def busy(words, count):
            raise OSError("busy")

        services = {"a": lambda words, count: [photo(n) for n in pictures], "b": busy}
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(references.SERVICES, services, clear=True), \
                mock.patch.object(references, "get", lambda url: pictures[int(Path(url).stem)]):
            refs = Path(tmp) / "refs"
            code, text = self.run_tool("find", "red thing", "--out", refs, "--services", "a,b")
            self.assertEqual(code, 0, text)
            self.assertIn("no answer", text)
            kept = json.loads((refs / "SOURCES.json").read_text(encoding="utf-8"))["photos"]
            # The copy, the web page and the tiny one are left out.
            self.assertEqual([k["title"] for k in kept], ["t1", "t5"])
            self.assertTrue(all(k["license"] == "CC0 1.0" for k in kept))
            self.assertNotIn(b"SecretCamera", (refs / "01.jpg").read_bytes())
            self.assertIn("https://x.test/page/5", (refs / "SOURCES.md").read_text(encoding="utf-8"))
            self.assertEqual(self.run_tool("find", "red thing", "--out", refs, "--services", "a")[0], 1, "kept unless --replace")
            self.assertEqual(self.run_tool("drop", refs, "7")[0], 1)
            self.assertEqual(self.run_tool("drop", refs, "1,2")[0], 1, "never the last one")
            self.assertEqual(self.run_tool("drop", refs, "1")[0], 0)
            self.assertFalse((refs / "01.jpg").exists())
            self.assertNotIn("page/1>", (refs / "SOURCES.md").read_text(encoding="utf-8"))


if __name__ == "__main__":
    unittest.main()
