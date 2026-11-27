#!/usr/bin/env bash
# Fill url, sha256, and size in the managed extra-data block from a tarball.
#
# By default this writes packaging/flatpark/_local/ (gitignored) and leaves
# the committed placeholder alone. Pass --in-place only for the real release
# URL you are about to submit.
#
#   packaging/flatpark/pin-tarball.sh dist/filamentmail-0.1.0-linux-x86_64.tar.gz \
#       https://github.com/LorenDB/filamentmail/releases/download/v0.1.0/filamentmail-0.1.0-linux-x86_64.tar.gz \
#       --in-place
#
# A local install test can serve the file over HTTP and pin that URL into
# _local/. file:// is not used; Flatpak's extra-data download expects HTTP.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)

if [[ $# -lt 2 || $# -gt 3 ]]; then
    echo "usage: $0 <tarball> <url> [--in-place]" >&2
    exit 2
fi

tarball=$1
url=$2
in_place=0
if [[ ${3:-} == --in-place ]]; then
    in_place=1
elif [[ -n ${3:-} ]]; then
    echo "usage: $0 <tarball> <url> [--in-place]" >&2
    exit 2
fi

if [[ ! -f $tarball ]]; then
    echo "not a file: $tarball" >&2
    exit 1
fi

case $url in
    https://*) ;;
    http://127.0.0.1:*|http://localhost:*|http://[::1]:*) ;;
    *)
        echo "url must be https, or http on localhost for a local test" >&2
        exit 1
        ;;
esac

python3 - "$here" "$tarball" "$url" "$in_place" <<'PY'
import hashlib, pathlib, shutil, sys

here = pathlib.Path(sys.argv[1])
tarball = pathlib.Path(sys.argv[2])
url = sys.argv[3]
in_place = sys.argv[4] == "1"

data = tarball.read_bytes()
digest = hashlib.sha256(data).hexdigest()
size = len(data)

src = here / "dev.lorendb.FilamentMail.yml"
text = src.read_text()
begin = "# BEGIN MANAGED EXTRA-DATA"
end = "# END MANAGED EXTRA-DATA"
try:
    pre, rest = text.split(begin, 1)
    block, post = rest.split(end, 1)
except ValueError:
    sys.exit("managed extra-data markers not found")

rewritten = []
seen = {"url": 0, "sha256": 0, "size": 0}
for line in block.splitlines(keepends=True):
    stripped = line.lstrip()
    indent = line[: len(line) - len(stripped)]
    key = stripped.split(":", 1)[0]
    nl = "\n" if line.endswith("\n") else ""
    if key == "url":
        rewritten.append(f"{indent}url: {url}{nl}")
        seen["url"] += 1
    elif key == "sha256":
        rewritten.append(f'{indent}sha256: "{digest}"{nl}')
        seen["sha256"] += 1
    elif key == "size":
        rewritten.append(f"{indent}size: {size}{nl}")
        seen["size"] += 1
    else:
        rewritten.append(line)

missing = [k for k, n in seen.items() if n != 1]
if missing:
    sys.exit(f"managed block fields not rewritten once: {missing}")

out_text = pre + begin + "".join(rewritten) + end + post
if in_place:
    dest = src
else:
    dest_dir = here / "_local"
    dest_dir.mkdir(exist_ok=True)
    for name in (
        "apply_extra.sh",
        "filament-app-wrapper",
        "dev.lorendb.FilamentMail.desktop",
        "dev.lorendb.FilamentMail.metainfo.xml",
        "dev.lorendb.FilamentMail.svg",
        "LICENSE",
        "flatpark.yml",
        "resolve-update.sh",
    ):
        source = here / name
        if source.is_file():
            target = dest_dir / name
            shutil.copy2(source, target)
            target.chmod(source.stat().st_mode)
    lic = here / "licenses"
    if lic.is_dir():
        shutil.copytree(lic, dest_dir / "licenses", dirs_exist_ok=True)
    dest = dest_dir / src.name

dest.write_text(out_text)
print(dest)
print(f"sha256 {digest}")
print(f"size {size}")
PY
