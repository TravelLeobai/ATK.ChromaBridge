from pathlib import Path
from probe import decode
import subprocess,sys,struct
base=Path(sys.argv[1])
raw=subprocess.check_output([str(base/'test.exe')])
d=decode(b'\x08'+raw)
assert d['rgb']==[(i,0,49) for i in range(63)]
assert d['valid'] and not d['autonomous'] and d['sequence']==1 and d['updates']==8
for bad in [raw,b'\x08'+raw[:-1],b'\x08BAD!'+raw[4:]]:
    try:
        decode(bad)
    except ValueError:
        continue
    raise AssertionError('malformed report accepted')
uf=(base/'atk_usb.uf2').read_bytes()
assert len(uf)%512==0
data=bytearray()
for i in range(len(uf)//512):
    block=uf[i*512:i*512+512]
    assert struct.unpack_from('<8I',block)==(0x0a324655,0x9e5d5157,8192,0x10000000+256*i,256,i,len(uf)//512,0xe48bff56)
    assert block[-4:]==bytes.fromhex('30 6f b1 0a')
    data.extend(block[32:288])
assert data==(base/'atk_usb.bin').read_bytes().ljust(len(data),b'\0')
print('PASS: 63 lamps, atomic updates, intensity, invalid range, probe decoding, UF2 round trip')
