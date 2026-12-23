"""Exercise published, signed images against new regular files only."""
from pathlib import Path
import argparse
import json
import os
import shutil
import struct
import subprocess
import tempfile
import time
import urllib.request

RELEASE = "1.0.81"
HOSTNAME = "aw-test-" + RELEASE.replace(".", "-")
IMAGES = {
    "rpi4b": ("Airwaves_OS_1.0.81_Rpi4b_noble_current_6.18.70_minimal.img.xz", 489086912),
    "uefi-x86": ("Airwaves_OS_1.0.81_Uefi-x86_trixie_current_6.18.71_minimal.img.xz", 1616651052),
    "liveusb-x86": ("Airwaves_OS_LiveUSB_1.0.81_x86_UEFI_trixie.img.xz", 1932662652),
}


def partitions(disk):
    header = disk.read(1024)
    assert header[510:512] == b"\x55\xaa"
    if header[512:520] == b"EFI PART":
        lba, count, stride = struct.unpack_from("<QII", header, 512 + 72)
        assert 0 < count <= 256 and stride in (128, 256, 512)
        for slot in range(count):
            disk.seek(lba * 512 + slot * stride)
            entry = disk.read(stride)
            if entry[:16] != bytes(16):
                start, last = struct.unpack_from("<QQ", entry, 32)
                yield slot + 1, start, last + 1 - start
    else:
        for slot in range(4):
            kind, start, count = struct.unpack_from("<B3xII", header, 450 + 16 * slot)
            if kind:
                yield slot + 1, start, count


def check_layout(target, board):
    found = []
    with target.open("rb") as disk:
        for slot, start, count in partitions(disk):
            disk.seek(start * 512)
            boot = disk.read(512)
            if b"AWCFG      " not in (boot[71:82], boot[43:54]):
                continue
            found.append(slot)
            assert 2048 <= count <= 524288
            assert HOSTNAME.encode() in disk.read(512 * (count - 1))
    assert len(found) == 1, found
    if board == "rpi4b":
        assert found == [3], found
    if board == "liveusb-x86":
        assert found == [4], found
    print(f"Verified one AWCFG for {board} in slot {found[0]} with test hostname")


def published_size(url):
    # Release asset links refuse HEAD, so ask for one byte and read the total.
    with urllib.request.urlopen(urllib.request.Request(url, headers={"Range": "bytes=0-0"}), timeout=60) as resp:
        assert resp.status == 206, resp.status
        return int(resp.headers["Content-Range"].rsplit("/", 1)[1])


def exercise(helper, board, directory):
    name, size = IMAGES[board]
    sums = Path(__file__).resolve().parents[1] / "crates/awflash-core/tests/release/SHA256SUMS"
    hashes = {file: sha for sha, file in (line.split() for line in sums.read_text().splitlines())}
    image = dict(id=f"{board}-stable-{RELEASE}", device=board, channel="stable", osVersion=RELEASE,
                 name=f"Airwaves OS {RELEASE} ({board})", compression="xz", downloadSize=size,
                 downloadSha256=hashes[name],
                 url=f"https://github.com/airframesio/airwaves-os/releases/download/v{RELEASE}/{name}")
    # The helper skips the size check when a digest is given, so check IMAGES here.
    published = published_size(image["url"])
    assert published == size, f"{name} is {published} bytes, not {size}"
    target = directory / "test.img"
    req = directory / "request.json"
    log = directory / "progress.ndjson"
    data = dict(source=dict(kind="catalog", image=image),
                device=dict(id="fixture", device=str(target), description="File-backed card",
                            sizeBytes=16 * 1024**3, removable=False, system=False),
                customization=dict(enabled=True, wifi={"ssid": ""}, hostname=HOSTNAME,
                                   channel="stable", timezone="Etc/UTC"),
                eject=False, verify=True)
    req.write_text(json.dumps(data))
    with subprocess.Popen([helper, "--dry-run", "--request", req, "--progress-file", log],
                          cwd=directory, env=dict(os.environ, TMPDIR=str(directory))) as proc:
        start = time.monotonic()
        phase = None
        while proc.poll() is None:
            if shutil.disk_usage(directory).free < 3 * 1024**3 or time.monotonic() - start > 900:
                proc.terminate()
                raise RuntimeError("Insufficient free space or timeout")
            if log.exists():
                try:
                    last = json.loads(log.read_text().splitlines()[-1])
                    if last["phase"] != phase:
                        phase = last["phase"]
                        print(board, phase, flush=True)
                except (ValueError, IndexError):
                    pass
            time.sleep(1)
        events = [json.loads(s) for s in log.read_text().splitlines()]
        print(events[-1])
        assert proc.returncode == 0 and not events[-1].get("warning") and events[-1]["phase"] == "done"
        assert {"checking", "writing", "verifying", "configuring"} <= {e["phase"] for e in events}
    check_layout(target, board)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("helper", type=Path)
    parser.add_argument("--board", choices=[*IMAGES, "all"], default="rpi4b")
    args = parser.parse_args()
    for board in IMAGES if args.board == "all" else [args.board]:
        with tempfile.TemporaryDirectory() as tmp:
            free = 6 if board == "rpi4b" else 12
            if shutil.disk_usage(tmp).free < free * 1024**3:
                raise SystemExit(f"At least {free} GiB free required for {board}")
            exercise(args.helper.resolve(), board, Path(tmp).resolve())
