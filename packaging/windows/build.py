"""Build with Python 3 and Unicode NSIS. Supply a matched Release pair and x64 MSVC redist."""
from pathlib import Path
import argparse
import subprocess
import tempfile
import hashlib
import shutil

parser = argparse.ArgumentParser()
parser.add_argument('--nsis', default='makensis.exe')
parser.add_argument('--app', type=Path, default=Path(__file__).resolve().parents[2]/'native/target/release')
parser.add_argument('--crt', type=Path, required=True)
parser.add_argument('--fw', type=Path, default=Path(r'C:\Users\黎翱白Leobai\Documents\Codex\2026-12-17\atk\outputs\RP2040-Zero'))
parser.add_argument('--out', type=Path, required=True)
a = parser.parse_args()
a.out.mkdir(parents=True,exist_ok=True)
with tempfile.TemporaryDirectory() as stage:
    for script in ['launcher.nsi','setup.nsi']:
        subprocess.run([a.nsis,'/V2','/INPUTCHARSET','UTF8',f'/DSTAGE={stage}',
                        f'/DAPP={a.app.resolve()}',f'/DCRT={a.crt.resolve()}',
                        f'/DFW={a.fw.resolve()}',script],
                       cwd=Path(__file__).resolve().parent,check=True)
    exe = a.out/'ATK-Bridge-Setup-x64.exe'
    shutil.copyfile(Path(stage)/exe.name,exe)
    digest = hashlib.sha256(exe.read_bytes()).hexdigest()
    exe.with_suffix('.sha256').write_text(f'{digest}  {exe.name}\n',encoding='ascii')
    print(exe.name,exe.stat().st_size,digest)
