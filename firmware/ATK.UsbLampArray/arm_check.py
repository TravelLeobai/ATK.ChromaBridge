"""Run compiled ARM HID callbacks with mocked ROM memory and divider routines."""
from pathlib import Path
import subprocess, struct
from unicorn import Uc, UC_ARCH_ARM, UC_MODE_THUMB, UC_MODE_MCLASS, UC_HOOK_CODE
from unicorn.arm_const import *
from probe import decode
root=Path('E:/atk-pico')
elf=root/'build/atk_usb.elf'
def tool(name,*args):
    return subprocess.check_output([root/'bin'/('arm-none-eabi-'+name+'.exe'),*args,elf],text=True)
sym={p[2]:int(p[0],16) for line in tool('nm').splitlines() if len(p:=line.split())==3}
cpu=Uc(UC_ARCH_ARM,UC_MODE_THUMB|UC_MODE_MCLASS)
cpu.mem_map(0x10000000,0x200000)
cpu.mem_map(0x20000000,0x40000)
cpu.mem_write(0x10000000,elf.with_suffix('.bin').read_bytes())
for line in tool('objdump','-h').splitlines():
    p=line.split()
    if len(p)>4 and p[1]=='.data':
        size,dst,src=[int(v,16) for v in p[2:5]]
        cpu.mem_write(dst,bytes(cpu.mem_read(src,size)))
regs=[UC_ARM_REG_R0,UC_ARM_REG_R1,UC_ARM_REG_R2,UC_ARM_REG_R3]
def mock(c,addr,size,name):
    a,b,n=[c.reg_read(r) for r in regs[:3]]
    if name=='__wrap_memcpy': c.mem_write(a,bytes(c.mem_read(b,n)))
    elif name=='__wrap_memset': c.mem_write(a,bytes([b&255])*n)
    else:
        c.reg_write(regs[0],a//b)
        c.reg_write(regs[1],a%b)
    c.reg_write(UC_ARM_REG_PC,c.reg_read(UC_ARM_REG_LR))
for name in ['__wrap_memcpy','__wrap_memset','__wrap___aeabi_uidivmod','__wrap___aeabi_idiv']:
    cpu.hook_add(UC_HOOK_CODE,mock,name,sym[name],sym[name])
def call(fn,*args):
    for r,v in zip(regs,args): cpu.reg_write(r,v)
    cpu.reg_write(UC_ARM_REG_SP,0x20030000)
    if len(args)>4: cpu.mem_write(0x20030000,struct.pack('<I',args[4]))
    cpu.reg_write(UC_ARM_REG_LR,0x100f0001)
    cpu.emu_start(sym[fn]|1,0x100f0000,count=100000)
    assert cpu.reg_read(UC_ARM_REG_PC)==0x100f0000
    return cpu.reg_read(regs[0])
buf=0x20020000
def get(i,id,n):
    assert call('tud_hid_get_report_cb',i,id,3,buf,n)==n
    return bytes(cpu.mem_read(buf,n))
def send(id,data):
    cpu.mem_write(buf,bytes(data))
    call('tud_hid_set_report_cb',0,id,3,buf,len(data))
call('tud_mount_cb')
assert get(0,1,22)[0]==63
for i in range(63):
    a=get(0,3,28)
    assert a[0]==i and a[25]==1
send(6,[0])
for i in range(0,63,8):
    p=bytearray(50)
    p[0]=min(8,63-i)
    p[1]=int(i==56)
    for j in range(p[0]):
        p[2+2*j]=i+j
        p[18+4*j:22+4*j]=bytes([i+j,24,49,1])
    send(4,p)
    frame=decode(b'\x08'+get(1,8,209))
    assert frame['sequence']==p[1]
assert frame['rgb']==[(i,24,49) for i in range(63)]
assert frame['updates']==8 and not frame['rejected'] and not frame['autonomous']
print('PASS ARM HID callbacks: attributes, 63 lamps, 8 grouped reports, full snapshot')

