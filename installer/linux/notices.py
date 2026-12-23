"""Collect package notices from Debian/Ubuntu and optional unpacked debs."""
from pathlib import Path
import shutil
import subprocess
import sys

root, libs = map(Path, sys.argv[1:])
docs = root / "usr/share/doc"
paths = [Path(shutil.which(p.name)) for p in (root / "usr/tools/bin").iterdir()]
for line in libs.read_text().splitlines():
    name, path = line.split(maxsplit=1)
    if (root / "usr/tools/lib" / name).exists():
        paths.append(Path(path))

owners = {}
for listing in Path("/var/lib/dpkg/info").glob("*.list"):
    name = listing.name.split(":")[0].removesuffix(".list")
    for line in listing.read_text().splitlines():
        owners[line] = name

for path in paths:
    real = path.resolve()
    package = owners.get(str(real)) or owners.get(str(path))
    if package:
        notice = Path("/usr/share/doc") / package / "copyright"
    else:
        # A build host may stage unpacked dependencies under a local usr/.
        prefix = next(p for p in real.parents if p.name == "usr")
        packages = {"mkvmerge": "mkvtoolnix", "mkvextract": "mkvtoolnix",
                    "libebml": "libebml5", "libmatroska": "libmatroska7"}
        package = packages[real.name.split(".")[0]]
        notice = prefix / "share/doc" / package / "copyright"
    dest = docs / package
    dest.mkdir(exist_ok=True)
    shutil.copyfile(notice, dest / "copyright")
