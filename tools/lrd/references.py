"""Collect CC0 reference photos of a subject, and lay them beside a model to compare.

    python tools/lrd/references.py find "bornean orangutan" --also "orangutan walking" -n 12
    python tools/lrd/references.py drop references/bornean-orangutan 4,5,8
    python tools/lrd/references.py compare orangutan.sculta --refs references/bornean-orangutan -o compare.png

`find` asks Openverse, iNaturalist (wildlife) and Wikimedia Commons, keeps only what each marks CC0, and writes
the photos with SOURCES.json and SOURCES.md (page, author, licence) into references/<subject>/. Look at them:
a search also finds signs, toys and drawings. `drop` deletes the bad ones by number.
`compare` puts numbered photos above renders of the model from the right, the front and at an angle.

Use the photos to judge proportion, posture and colour. git ignores references/. Needs Pillow.
"""
import argparse
import hashlib
import io
import json
import re
import ssl
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
AGENT = "sculta-references/1.0"
CC0 = "https://creativecommons.org/publicdomain/zero/1.0/"
MAX_BYTES = 25_000_000


def certificates() -> ssl.SSLContext:
    """certifi's list where it is installed: the one Windows gives Python can be out of date."""
    try:
        import certifi
    except ImportError:
        return ssl.create_default_context()
    return ssl.create_default_context(cafile=certifi.where())


def get(url: str, limit: int = MAX_BYTES, tries: int = 3) -> bytes:
    if not url.startswith("https://"):
        raise ValueError(f"not an https address: {url}")
    for attempt in range(tries):
        try:
            with urllib.request.urlopen(urllib.request.Request(url, headers={"User-Agent": AGENT}), timeout=20, context=certificates()) as r:
                data = r.read(limit + 1)
            if len(data) > limit:
                raise ValueError("file too large")
            return data
        except urllib.error.HTTPError as e:
            if e.code not in (429, 500, 502, 503) or attempt == tries - 1:
                raise
        time.sleep(1.5 * (attempt + 1))
    raise AssertionError("unreachable")


def ask(base: str, **query) -> dict:
    answer = json.loads(get(f"{base}?{urllib.parse.urlencode(query)}"))
    if "error" in answer:
        # Wikimedia says so in a normal answer; without this it looks like "no photos".
        raise OSError(plain(str((answer["error"] or {}).get("info") if isinstance(answer["error"], dict) else answer["error"])))
    return answer


def plain(html: str) -> str:
    return re.sub(r"\s+", " ", re.sub(r"<[^>]*>", "", html or "")).strip()


# Each parser takes the service's answer and gives back only the photos it marks CC0.

def parse_openverse(answer: dict) -> list[dict]:
    return [
        {"image": r["url"], "page": r["foreign_landing_url"], "author": r.get("creator") or "unknown", "title": r.get("title") or "", "from": f"Openverse ({r.get('source')})"}
        for r in answer.get("results", [])
        if r.get("license") == "cc0" and r.get("url") and not r.get("mature")
    ]


def parse_inaturalist(answer: dict) -> list[dict]:
    out = []
    for seen in answer.get("results", []):
        # One photo of each animal, for variety.
        photo = next((p for p in seen.get("photos", []) if p.get("license_code") == "cc0" and p.get("url")), None)
        if photo:
            user = seen.get("user") or {}
            out.append({
                "image": photo["url"].replace("/square.", "/large."), "page": f"https://www.inaturalist.org/photos/{photo['id']}",
                "author": user.get("name") or user.get("login") or "unknown", "title": (seen.get("taxon") or {}).get("name") or "", "from": "iNaturalist",
            })
    return out


def parse_commons(answer: dict) -> list[dict]:
    out = []
    pages = (answer.get("query") or {}).get("pages") or {}
    for page in sorted(pages.values(), key=lambda p: p.get("index", 0)):
        info = (page.get("imageinfo") or [{}])[0]
        meta = info.get("extmetadata") or {}
        if (meta.get("License") or {}).get("value") != "cc0" or info.get("mime") not in ("image/jpeg", "image/png"):
            continue
        out.append({
            "image": info.get("thumburl") or info["url"], "page": info["descriptionurl"], "author": plain((meta.get("Artist") or {}).get("value")) or "unknown",
            "title": page["title"].removeprefix("File:"), "from": "Wikimedia Commons",
        })
    return out


def openverse(words: str, count: int) -> list[dict]:
    return parse_openverse(ask("https://api.openverse.org/v1/images/", q=words, license="cc0", page_size=min(count, 20)))


def inaturalist(words: str, count: int) -> list[dict]:
    return parse_inaturalist(ask("https://api.inaturalist.org/v1/observations", taxon_name=words, photo_license="cc0", photos="true", order_by="votes", per_page=min(count, 50)))


def commons(words: str, count: int) -> list[dict]:
    return parse_commons(ask(
        "https://commons.wikimedia.org/w/api.php", action="query", format="json", generator="search", gsrnamespace=6, gsrlimit=min(count, 50),
        gsrsearch=f"{words} filetype:bitmap haswbstatement:P275=Q6938433", prop="imageinfo", iiprop="url|mime|extmetadata", iiurlwidth=1280))


SERVICES = {"inaturalist": inaturalist, "openverse": openverse, "commons": commons}


def interleave(lists: list[list[dict]]) -> list[dict]:
    """One from each list in turn, each picture once."""
    seen, out = set(), []
    for i in range(max(map(len, lists), default=0)):
        for one in lists:
            if i < len(one) and one[i]["page"] not in seen:
                seen.add(one[i]["page"])
                out.append(one[i])
    return out


def slug(text: str) -> str:
    return re.sub(r"[^a-z0-9]+", "-", text.lower()).strip("-") or "subject"


def find(args) -> int:
    from PIL import Image

    out = args.out or Path("references") / slug(args.subject)
    if (out / "SOURCES.json").exists() and not args.replace:
        print(f"{out} already holds references; --replace collects them again", file=sys.stderr)
        return 1
    lists = []
    for name in args.services.split(","):
        for words in [args.subject, *args.also]:
            try:
                got = SERVICES[name](words, args.count * 2)
                print(f"{name}: {len(got)} CC0 for '{words}'")
                lists.append(got)
            except (OSError, ValueError, KeyError) as e:
                print(f"{name}: no answer for '{words}' ({e})", file=sys.stderr)
    out.mkdir(parents=True, exist_ok=True)
    if args.replace and (out / "SOURCES.json").exists():
        for old in json.loads((out / "SOURCES.json").read_text(encoding="utf-8"))["photos"]:
            (out / Path(old["file"]).name).unlink(missing_ok=True)
    kept, hashes = [], set()
    for item in interleave(lists):
        if len(kept) == args.count:
            break
        try:
            picture = Image.open(io.BytesIO(get(item["image"])))
            picture.load()
        except (OSError, ValueError, Image.DecompressionBombError) as e:
            print(f"skipped {item['page']} ({e})", file=sys.stderr)
            continue
        picture = picture.convert("RGB")
        digest = hashlib.sha256(picture.tobytes()).hexdigest()
        if digest in hashes or min(picture.size) < args.min_size:
            continue
        hashes.add(digest)
        picture.thumbnail((1280, 1280))
        # Written anew, so nothing but the picture (no location, no device) is kept from the file.
        name = f"{len(kept) + 1:02}.jpg"
        picture.save(out / name, quality=88)
        kept.append({"file": name, **item, "license": "CC0 1.0", "license_url": CC0})
    if not kept:
        print("no CC0 photo found: try the Latin name, a plainer word, or --also", file=sys.stderr)
        return 1
    write_sources(out, {"subject": args.subject, "collected": time.strftime("%Y-%m-%d"), "photos": kept})
    print(f"{out}: {len(kept)} photos; look at sheet.png")
    return 0


def write_sources(out: Path, record: dict) -> None:
    """SOURCES.json, SOURCES.md and the overview, for the photos of `record`."""
    photos = record["photos"]
    (out / "SOURCES.json").write_text(json.dumps(record, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    rows = [f"| {k['file']} | {k['title'].replace('|', '/')} | {k['author'].replace('|', '/')} | {k['from']} | <{k['page']}> |" for k in photos]
    (out / "SOURCES.md").write_text(
        f"# References: {record['subject']}\n\nAll marked [CC0 1.0]({CC0}) by their source on {record['collected']}.\n\n| File | Title | Author | From | Page |\n|---|---|---|---|---|\n" + "\n".join(rows) + "\n",
        encoding="utf-8")
    sheet([(k["file"], out / k["file"]) for k in photos], out / "sheet.png")


def drop(args) -> int:
    record = json.loads((args.refs / "SOURCES.json").read_text(encoding="utf-8"))
    bad = numbered(args.numbers)
    unknown = bad - {p["file"] for p in record["photos"]}
    if unknown or len(bad) == len(record["photos"]):
        print(f"no photo {', '.join(sorted(unknown))}" if unknown else "that would leave no photo", file=sys.stderr)
        return 1
    record["photos"] = [p for p in record["photos"] if p["file"] not in bad]
    for name in bad:
        (args.refs / name).unlink(missing_ok=True)
    write_sources(args.refs, record)
    print(f"{args.refs}: {len(record['photos'])} photos left")
    return 0


def numbered(text: str) -> set[str]:
    return {f"{int(n):02}.jpg" for n in text.split(",") if n.strip()}


def sheet(cells: list, target: Path, cols: int = 4, cell=(400, 320)) -> None:
    """Pictures in rows, each with its label. `None` starts a new row."""
    from PIL import Image, ImageDraw

    rows, row = [], []
    for c in cells:
        if c is not None:
            row.append(c)
        if row and (c is None or len(row) == cols):
            rows.append(row)
            row = []
    if row:
        rows.append(row)
    page = Image.new("RGB", (cell[0] * max(map(len, rows)), cell[1] * len(rows)), (236, 238, 243))
    draw = ImageDraw.Draw(page)
    for y, row in enumerate(rows):
        for x, (label, path) in enumerate(row):
            with Image.open(path) as im:
                im = im.convert("RGB")
            im.thumbnail((cell[0] - 8, cell[1] - 24))
            left, top = x * cell[0], y * cell[1]
            page.paste(im, (left + (cell[0] - im.width) // 2, top + 20 + (cell[1] - 20 - im.height) // 2))
            draw.text((left + 6, top + 4), label, fill=(30, 32, 40))
    page.save(target)


def compare(args) -> int:
    photos = json.loads((args.refs / "SOURCES.json").read_text(encoding="utf-8"))["photos"]
    skip = numbered(args.skip)
    names = [Path(p["file"]).name for p in photos]
    cells = [(n, args.refs / n) for n in names if n not in skip and (args.refs / n).exists()]
    if not cells:
        print("no photos left to compare with", file=sys.stderr)
        return 1
    with tempfile.TemporaryDirectory() as tmp:
        cells.append(None)
        for view in args.views.split(","):
            png = Path(tmp) / f"{view}.png"
            cmd = [str(args.sculta), "render", "--scene", "--view", view, "--size", "800", "-o", str(png), args.model.name]
            if args.pose:
                cmd[3:3] = ["--pose", args.pose, "--time", str(args.time)]
            done = subprocess.run(cmd, cwd=args.model.resolve().parent, capture_output=True, text=True, encoding="utf-8")
            if done.returncode:
                print(done.stderr.strip(), file=sys.stderr)
                return 1
            cells.append((f"model, {view}", png))
        sheet(cells, args.out)
    print(f"{args.out}: {len(cells) - 1 - len(args.views.split(','))} photos above the model")
    return 0


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = ap.add_subparsers(dest="command", required=True)
    f = sub.add_parser("find", help="collect CC0 photos")
    f.add_argument("subject", help="what to look for; for animals the Latin name finds most")
    f.add_argument("--also", action="append", default=[], help="another search for the same subject (a view, a pose, another name)")
    f.add_argument("-n", "--count", type=int, default=12)
    f.add_argument("--out", type=Path, help="default: references/<subject>")
    f.add_argument("--services", default=",".join(SERVICES), help="default: %(default)s")
    f.add_argument("--min-size", type=int, default=400, help="shortest side in pixels")
    f.add_argument("--replace", action="store_true")
    d = sub.add_parser("drop", help="delete photos that show something else")
    d.add_argument("refs", type=Path)
    d.add_argument("numbers", help="4,5,8")
    c = sub.add_parser("compare", help="photos and renders of a .sculta model on one sheet")
    c.add_argument("model", type=Path)
    c.add_argument("--refs", type=Path, required=True)
    c.add_argument("--skip", default="", help="photo numbers to leave out: 3,7")
    c.add_argument("--views", default="right,front,iso")
    c.add_argument("--pose", help="a pose or clip of the model, with --time")
    c.add_argument("--time", type=float, default=0.0)
    c.add_argument("--sculta", type=Path, default=ROOT / "target/release/sculta.exe")
    c.add_argument("-o", "--out", type=Path, default=Path("compare.png"))
    args = ap.parse_args(argv)
    if args.command == "find":
        unknown = [s for s in args.services.split(",") if s not in SERVICES]
        if unknown or args.count < 1:
            ap.error(f"unknown service {unknown[0]} (have: {', '.join(SERVICES)})" if unknown else "--count must be 1 or more")
        return find(args)
    return drop(args) if args.command == "drop" else compare(args)


if __name__ == "__main__":
    sys.exit(main())
