import json, os, sys, time, uuid, threading, subprocess
import winrm

s = winrm.Session('http://172.19.171.89:5985/wsman', auth=('User', 'Passw0rd!'), transport='ntlm')
CLI = r'E:\Documents\deepseek-harness\default-workspace\ATK.ChromaBridge\native\target\release\atkbridge.exe'
WORK = r'D:\lab\native-relay'
os.makedirs(WORK, exist_ok=True)
RGB = os.path.join(WORK, 'rgb.json')
STATE = os.path.join(WORK, 'state-' + uuid.uuid4().hex + '.json')
PS = r"$r=(& 'C:\atk-lab\atkbridge-intensity.exe' lamparray driver-snapshot --json); $r"

def snap():
    r = s.run_ps(PS)
    txt = r.std_out.decode('utf-8', 'ignore').strip()
    if not txt.startswith('{'):
        return None
    try:
        return json.loads(txt)
    except Exception:
        return None

def write_rgb(rgb):
    tmp = RGB + '.tmp'
    with open(tmp, 'wb') as f:
        f.write(json.dumps(rgb, separators=(',', ':')).encode())
    os.replace(tmp, RGB)

stop = threading.Event()
stats = {'writes': 0, 'seqs': set(), 'errors': 0, 'epoch': None}

def loop():
    while not stop.is_set():
        d = snap()
        if not d:
            stats['errors'] += 1; continue
        if d.get('mode') != 'hardware-virtual' or d.get('lampCount') != 63 or not d.get('valid'):
            stats['errors'] += 1; continue
        sn = d.get('snapshot') or {}
        if sn.get('rejected', 0) != 0:
            stats['errors'] += 1; continue
        rgb = d.get('rgb')
        if not isinstance(rgb, list) or len(rgb) != 63:
            stats['errors'] += 1; continue
        if stats['epoch'] is None:
            stats['epoch'] = d.get('deviceEpoch')
        if d.get('deviceEpoch') != stats['epoch']:
            stats['errors'] += 1; continue
        write_rgb(rgb)
        stats['writes'] += 1
        stats['seqs'].add(d.get('sequence'))

t = threading.Thread(target=loop, daemon=True); t.start()
time.sleep(3)
print('relay before writer: writes=%d errors=%d distinct_seq=%d' % (stats['writes'], stats['errors'], len(stats['seqs'])), flush=True)
p = subprocess.run([CLI, 'velota-test', 'live', RGB, '--require-real', '--allow-write', '--hold-ms', '5000', '--state-file', STATE], capture_output=True, timeout=90)
print('writer exit', p.returncode, flush=True)
print('STDOUT', p.stdout.decode('utf-8', 'ignore')[:3000], flush=True)
print('STDERR', p.stderr.decode('utf-8', 'ignore')[:1000], flush=True)
stop.set(); t.join(timeout=2)
seqs = sorted(x for x in stats['seqs'] if isinstance(x, int))
print('relay total: writes=%d errors=%d distinct_seq=%d source_seq=%s..%s' % (stats['writes'], stats['errors'], len(stats['seqs']), seqs[0] if seqs else None, seqs[-1] if seqs else None))
