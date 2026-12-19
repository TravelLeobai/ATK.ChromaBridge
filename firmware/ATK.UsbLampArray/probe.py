"""Read only the lab bridge feature report. Never opens the ATK keyboard."""
import argparse
import json
import struct
import time

def decode(raw):
    if len(raw)!=210 or raw[:5]!=b'\x08ATK1' or raw[5]!=63 or raw[6]>1 or raw[7]>1:
        raise ValueError('unexpected bridge report')
    seq,updates,rejected = struct.unpack_from('<III',raw,9)
    return dict(sequence=seq,updates=updates,rejected=rejected,valid=bool(raw[6]),
                autonomous=bool(raw[7]),rgb=list(struct.iter_unpack('BBB',raw[21:])))

def main():
    import hid
    ap=argparse.ArgumentParser()
    ap.add_argument('--seconds',type=float,default=15)
    ap.add_argument('--json',action='store_true')
    args=ap.parse_args()
    matches=[d for d in hid.enumerate(0xcafe,0xa763)
             if d['usage_page']==0xff42 and d['usage']==1
             and d['product_string']=='ATK Chroma USB Bridge']
    if len(matches)!=1:
        raise SystemExit(f'Expected one ATK USB Bridge, found {len(matches)}')
    dev=hid.device()
    dev.open_path(matches[0]['path'])
    try:
        end=time.monotonic()+args.seconds
        last=None
        while time.monotonic()<end:
            d=decode(bytes(dev.get_feature_report(8,210)))
            if d!=last:
                print(json.dumps(d) if args.json else
                      f"seq={d['sequence']} updates={d['updates']} rejected={d['rejected']} "
                      f"valid={d['valid']} auto={d['autonomous']} lamp0={d['rgb'][0]} "
                      f"unique={len(set(d['rgb']))}",flush=True)
                last=d
            time.sleep(.03)
        if not last or not last['valid'] or last['autonomous'] or last['rejected']:
            raise SystemExit('No clean active frame at end of probe')
    finally:
        dev.close()

if __name__=='__main__':
    main()
