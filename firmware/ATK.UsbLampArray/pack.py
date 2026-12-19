"""Pack a flash-linked RP2040 image, verifying the VHF descriptor boundary."""
from pathlib import Path
import sys, struct, re

src = Path(__file__).resolve().parents[2]/'drivers/ATK.VirtualLampArray/descriptor/AtkLampArrayReportDescriptor.h'
body = src.read_text().split('AtkLampArrayReportDescriptorNoPad[')[1].split('};')[0]
desc = bytes(int(x,16) for x in re.findall(r'0x([0-9a-fA-F]{2})',re.sub(r'/\*.*?\*/','',body,flags=re.S)))
image = Path(sys.argv[1])
data = image.read_bytes()
assert desc[-24:] == bytes.fromhex('c0 06 00 ff 09 01 a1 01 85 07 09 01 15 00 26 ff 00 75 08 95 01 91 02 c0')
assert desc in data and 256 < len(data) <= 2**21
blocks = []
count = (len(data)+255)//256
for i in range(count):
    hdr = struct.pack('<8I',0x0a324655,0x9e5d5157,0x2000,0x10000000+256*i,256,i,count,0xe48bff56)
    blocks.append((hdr+data[i*256:i*256+256]).ljust(508,b'\0')+struct.pack('<I',0x0ab16f30))
image.with_suffix('.uf2').write_bytes(b''.join(blocks))
print('UF2 blocks:',count,'LampArray bytes:',len(desc)-23)
