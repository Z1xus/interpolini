import hashlib
import sys
from collections import defaultdict
from pathlib import Path

registries = list(Path(sys.argv[1]).glob("registry/src/*"))
prefixes = ("LICENSE", "LICENCE", "license", "COPYING", "NOTICE", "UNLICENSE")
licenses = defaultdict(set)
for line in sys.stdin:
    fields = line.split()
    if len(fields) != 2 or not fields[1].startswith("v"):
        continue
    crate = f"{fields[0]}-{fields[1][1:]}"
    for registry in registries:
        folder = registry / crate
        if not folder.is_dir():
            continue
        for path in folder.iterdir():
            if path.name.startswith(prefixes) and path.is_file():
                licenses[path.read_bytes()].add(crate)

for text in sorted(licenses, key=lambda data: hashlib.sha256(data).digest()):
    names = " ".join(sorted(licenses[text]))
    sys.stdout.buffer.write(names.encode() + b" \n\n" + text + b"\n\n")
