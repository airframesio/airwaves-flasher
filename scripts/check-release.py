"""Exercise the signed, published Pi image against a new sparse file only."""
from pathlib import Path
import argparse
import json
import os
import shutil
import struct
import subprocess
import tempfile
import time

parser=argparse.ArgumentParser(description=__doc__)
parser.add_argument('helper',type=Path)
args=parser.parse_args()
with tempfile.TemporaryDirectory() as tmp:
    d=Path(tmp).resolve()
    if shutil.disk_usage(d).free<6*1024**3:
        raise SystemExit('At least 6 GiB free required for this test')
    name='Airwaves_OS_1.0.79_Rpi4b_noble_current_6.18.68_minimal.img.xz'
    image=dict(id='rpi4b-stable-1.0.79',device='rpi4b',channel='stable',osVersion='1.0.79',
               name='Airwaves OS 1.0.79 (rpi4b)',compression='xz',downloadSize=407687776,
               downloadSha256='3aa0a6c49ec35d07b2817e54b93425124c9e866d1cfe6f4b95a0fbc38837c83a',
               url='https://github.com/airframesio/airwaves-os/releases/download/v1.0.79/'+name)
    target=d/'test.img'
    req=d/'request.json'
    log=d/'progress.ndjson'
    data=dict(source=dict(kind='catalog',image=image),device=dict(id='fixture',device=str(target),
              description='File-backed card',sizeBytes=16*1024**3,removable=False,system=False),
              customization=dict(enabled=True,wifi={'ssid':''},hostname='aw-pi-test-79',channel='stable',timezone='Etc/UTC'),
              eject=False,verify=True)
    req.write_text(json.dumps(data))
    with subprocess.Popen([args.helper.resolve(),'--dry-run','--request',req,'--progress-file',log],
                          cwd=d,env=dict(os.environ,TMPDIR=str(d))) as proc:
        start=time.monotonic()
        phase=None
        while proc.poll() is None:
            if shutil.disk_usage(d).free<3*1024**3 or time.monotonic()-start>600:
                proc.terminate()
                raise RuntimeError('Insufficient free space or timeout')
            if log.exists():
                try:
                    last=json.loads(log.read_text().splitlines()[-1])
                    if last['phase']!=phase:
                        phase=last['phase']
                        print(phase,flush=True)
                except (ValueError,IndexError):
                    pass
            time.sleep(1)
        events=[json.loads(s) for s in log.read_text().splitlines()]
        print(events[-1])
        assert proc.returncode==0 and not events[-1].get('warning') and events[-1]['phase']=='done'
        assert {'checking','writing','verifying','configuring'} <= {e['phase'] for e in events}
    found=[]
    with target.open('rb') as disk:
        header=disk.read(512)
        for i in range(4):
            kind,lba,count=struct.unpack_from('<B3xII',header,450+16*i)
            if not kind:
                continue
            disk.seek(lba*512)
            boot=disk.read(512)
            if b'AWCFG      ' not in (boot[71:82],boot[43:54]):
                continue
            found.append(i+1)
            assert count==131072
            assert b'aw-pi-test-79' in disk.read(512*(count-1))
    assert found==[3],found
    print('Verified exactly one AWCFG in original MBR slot 3 with test hostname')
