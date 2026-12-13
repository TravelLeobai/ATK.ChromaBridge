# Building and installing ATK.VirtualLampArray

This directory ships **source that compiles in one pass under an EWDK**. It is
not a built package, and this machine cannot produce or load one — the evidence
for that is at the bottom, because "it should build" is not a claim worth much
without it.

## What is here

```
ATK.VirtualLampArray/
  driver/
    Device.h                       device context, ring queue, build defaults
    Device.c                       DriverEntry, EvtDeviceAdd, PnP, IOCTLs, frame ring
    VhfBridge.c                    VhfCreate/VhfStart/VhfDelete + the async callbacks
    AtkLampProtocol.h/.c           HID wire format -- portable C, no Windows headers
    AtkLampTopologyTable.h         generated 63/126 lamp geometry
    AtkLampArrayIoctl.h            user-kernel ABI (structures only)
    AtkLampArrayPublic.h           interface/container/class GUIDs, IOCTL codes
    ATK.VirtualLampArray.inf       root-enumerated device, vhf lower filter
    ATK.VirtualLampArray.vcxproj   KMDF project
    ATK.VirtualLampArray.sln
  descriptor/
    AtkLampArrayReportDescriptor.h generated descriptor bytes (407 / 401)
    README.md                      item-by-item correspondence, layout tables,
                                   and the three discrepancies with protocol.rs
  installer/
    AtkVlamp.Common.ps1            shared helpers
    install.ps1                    pnputil stage + devcon install + verification
    uninstall.ps1                  remove devnodes, then the package, then verify
  tests/
    vectors.json                   language-neutral vectors (shared with Rust)
    vectors.h                      the same vectors as C++ tables (generated)
    test_vectors.cpp               descriptor + vector + geometry + feature tests
    run_tests.ps1                  build and run them; no driver needed
  tools/
    gen_assets.py                  regenerates the descriptor, the geometry and vectors
```

## EWDK components required

The project uses the WDK's `WindowsKernelModeDriver10.0` toolset. An EWDK with
these pieces is enough; a Visual Studio install with the WDK + a matching MSVC
toolset also works.

| Component | Why | Where in the EWDK |
|---|---|---|
| WDK **km** headers | `ntddk.h`, `wdm.h`, `wdf.h`, `wdfver.h` | `Program Files\Windows Kits\10\Include\<ver>\km` |
| WDK **shared** headers | `vhf.h`, `hidport.h`, `guiddef.h`, `ntstatus.h` | `...\Include\<ver>\shared` |
| `VhfKm.lib` | `VhfCreate` / `VhfStart` / `VhfDelete` / `VhfAsyncOperationComplete` | `...\Lib\<ver>\km\x64\VhfKm.lib` |
| KMDF 1.33 libs | the rest of `Wdf*` | `...\Lib\<ver>\km\x64\` + `...\Lib\wdf\kmdf\x64\1.33` |
| MSVC x64 toolset (`cl.exe`, `link.exe`) | compiles and links the driver | EWDK build environment |
| `msbuild.exe` | drives the `.sln` | EWDK build environment |
| `Inf2Cat.exe`, `stampinf.exe` | catalog + version stamping | `...\bin\<ver>\x64\` |
| `signtool.exe` | signs `.sys` and `.cat` | Windows SDK in the EWDK |
| `devcon.exe` | creates the root-enumerated devnode | `...\Tools\x64\devcon.exe` |

`KmdfLibraryVersion` in the INF is `1.33`. That must be **no newer than** the
KMDF the target OS ships, or the driver installs and then fails to start with
`STATUS_DRIVER_UNABLE_TO_LOAD`. Windows 11 22H2+ has 1.33; for an older target
lower it (1.31 for 21H2, 1.27 for 2004, 1.15 for 1809) in both the INF and the
project.

## Build

From an **elevated** EWDK build environment window (`LaunchBuildEnv.cmd`):

```bat
cd drivers\ATK.VirtualLampArray\driver
msbuild ATK.VirtualLampArray.sln /p:Configuration=Release /p:Platform=x64 /m
```

Output lands in `..\bin\x64\Release\` (see `OutDir` in the project):
`ATK.VirtualLampArray.sys`, `ATK.VirtualLampArray.inf`.

Nothing in the project is x86-specific; a 32-bit build would need an `x86`
configuration and a second `[ATK.NTx86]` model section, and Arm64 needs
`[ATK.NTarm64]`. Only `NTamd64` is declared, deliberately — an INF that claims
platforms it was not built for is how you get a device that installs and does
nothing.

## Signing

Two signatures are wanted: the `.sys` (so the kernel loader accepts it) and the
`.cat` (so the package is accepted as a whole).

```bat
stampinf -f ATK.VirtualLampArray.inf -d * -v 1.0.0.0
Inf2Cat /driver:..\bin\x64\Release /os:10_VB_X64
signtool sign /v /fd SHA256 /a /s My /n "<certificate CN>" ..\bin\x64\Release\ATK.VirtualLampArray.sys
signtool sign /v /fd SHA256 /a /s My /n "<certificate CN>" ..\bin\x64\Release\ATK.VirtualLampArray.cat
```

(`Inf2Cat /os:` accepts a comma-separated list of OS tokens; use whatever the
installed version lists under `Inf2Cat /?`. `10_VB_X64` — Windows 10 1903 and
later — is the lowest token that covers every API this driver calls.)

Three ways a package ends up loadable, in increasing order of how much work you
want:

1. **Test signing** (`bcdedit /set testsigning on`, reboot) with a
   self-signed certificate in the local machine store. Fine on a dedicated test
   VM. **It does not work on this machine** — see below.
2. **Attestation signing** through Partner Center: no HLK run needed for a
   driver like this, but it does need a Partner Center account and an EV
   certificate. This is the realistic route for anything distributed.
3. **WHQL** — heavier than this needs.

Nothing in this directory enables test signing, weakens Secure Boot, or changes
HVCI. Those are machine-wide security decisions and not a driver's business.

## Install

Elevated PowerShell, after a successful build:

```powershell
cd drivers\ATK.VirtualLampArray\installer
.\install.ps1
```

`install.ps1` stages the package with `pnputil /add-driver … /install`, then
creates the device with `devcon install ATK.VirtualLampArray.inf
ROOT\ATKChromaLampArray`, then verifies that the device started, that a HID
child appeared under it, and that the `ATKVLamp` service is registered. If
`devcon.exe` is not on the machine it stops with three concrete alternatives
rather than half-installing.

Uninstall:

```powershell
.\uninstall.ps1 -Force
```

It removes every devnode (including non-present ones), then deletes the
published `oemNN.inf` with `pnputil /delete-driver … /uninstall /force`, then
re-enumerates and fails loudly if anything is left. Leaving a phantom devnode is
the usual way an uninstall becomes a reinstall problem, which is why the script
checks instead of assuming.

## Test without a driver

```powershell
cd drivers\ATK.VirtualLampArray\tests
.\run_tests.ps1
```

The tests compile `driver/AtkLampProtocol.c` — the same translation unit the
driver links — with any C++17 compiler: `cl.exe` from the EWDK, or `g++`, or
`clang++`. They need no WDK, no device and no administrator rights.

What they cover: the descriptor's structure and hash, all 21 report vectors
(valid, truncated, out-of-range lamp, unknown report ID, both multi-update
layouts), a sweep that cuts a valid report at every length and requires an error
at each, the 63/126 geometry tables, and the feature-report encoders.

Result on this machine (WSL `g++ 12`, `-Wall -Wextra -Werror`):

```
1249 checks, 0 failure(s)
```

This is the strongest verification available here: the wire-format code is the
code the driver runs, and it is checked against vectors derived from the same
constants as `protocol.rs`.

## Why *this* machine cannot build or load it

Collected on the machine this source was written on, Windows 11 29612 Insider
Preview:

```
Include\10.0.22621.0\  ->  cppwinrt  shared  ucrt  um  winrt        (no km)
Lib\10.0.22621.0\      ->  ucrt  ucrt_enclave  um                  (no km)

FOUND   vhf.h      ...\Include\10.0.22621.0\shared\vhf.h
MISSING wdf.h
MISSING hidport.h
MISSING wdfver.h
MISSING VhfKm.lib
MISSING WdfLdr.sys

MISSING cl.exe  msbuild.exe  link.exe  signtool.exe  Inf2Cat.exe  makecat.exe  devcon.exe
```

So: the WDK is installed in "user-mode only" form. `vhf.h` is present (it lives
in `shared`, and that is why the VHF API in this code is transcribed from the
real header rather than from memory), but the kernel headers, `wdf.h`, the KMDF
libraries and `VhfKm.lib` are all absent, and there is no MSVC or MSBuild at
all. A KMDF driver cannot be compiled from `um`/`shared` headers alone — the
first `#include <wdf.h>` in `Device.h` is where it stops.

Loading is blocked for a second, independent reason:

```
HKLM\SYSTEM\CurrentControlSet\Control\DeviceGuard\Scenarios\HypervisorEnforcedCodeIntegrity\Enabled = 1
HKLM\SYSTEM\CurrentControlSet\Control\CI\State\HVCIEnabled = 1
```

With HVCI (Memory Integrity) on, only kernel code signed by a chain the code
integrity policy trusts will load. A test-signed driver is refused, so
`testsigning on` would not be sufficient here even if this machine could build
the package. The three legitimate options are listed under Signing above; none
of them were attempted, and the BCD, Secure Boot state and HVCI setting were
left untouched.

## What still needs verifying on a real target

Honest list of things that only a machine with an EWDK (and a signing route)
can confirm. Each is written so the failure is visible rather than silent:

1. **`EvtVhfAsyncOperation*` signatures.** Taken from the installed
   `shared\vhf.h` (Windows 11 22621) and used with
   `WDF_..._INIT`-style assignment; if the target WDK's header differs the
   compiler will say so at the assignment, not at run time.
2. **Whether the host prefixes the report ID inside `HID_XFER_PACKET.reportBuffer`.**
   The driver learns it from the first packet (`ReportIdPrefixed`, `-1` =
   undecided) and then stays consistent. If the first packet after load were a
   malformed one, the guess could be wrong; the `GET_STATE` IOCTL reports the
   decided value (`LastRejectedReportId` will show the rejected ID).
3. **The attributes padding byte** and **the multi-update field order** — both
   documented in `descriptor/README.md`, both switchable without touching
   anything else. These are the two places where `descriptor.rs` and
   `protocol.rs` disagree, so one of them has to lose; the driver is built so
   that either answer works.
4. **The HID child enumerating.** If `install.ps1` reports "no HID child", check
   `LowerFilters` contains `vhf` on the device, and that the KMDF version
   matches (both above).
5. **The name shown by Dynamic Lighting.** The INF sets
   `DeviceDesc`/friendly name to **ATK FUZZY63 V2 — Chroma Bridge** on our own
   devnode. The HID child that VHF creates has no string of its own: VHF's
   configuration surface has no product-string field, so the name Settings shows
   is derived from the child's hardware ID (`HID\VID_0000&PID_0000`). Nothing in
   the pipeline should key on a display string anyway — the interface GUID and
   the container ID are the identity.

## Protocol notes the consumer needs

* The driver owns the HID transport. It validates report structure, applies
  colours to a staging buffer, commits on `LampUpdateFlags` bit 0
  (`LampUpdateComplete`), and pushes the committed frame into an 8-slot ring.
* **Nothing blocks.** An output report is applied and completed on the spot. If
  no consumer reads, the oldest unread frame is overwritten and
  `DroppedFrames` counts it; `GET_FRAME` returns `STATUS_NOT_FOUND` rather than
  waiting. There is no pended IRP anywhere in the write path, so a missing
  consumer cannot stall the HID stack.
* Frames carry a monotonic `Sequence`, the commit `Timestamp100ns`
  (`KeQueryInterruptTime`), `AutonomousMode` at commit time, and flags for
  "a partial batch was open before this one" and "autonomous mode was on".
* Both 63- and 126-lamp topologies are supported; the descriptor is identical
  for both, so switching does not re-enumerate. `IOCTL_ATK_VLAMP_SET_TOPOLOGY`
  clears the queue.
* Staging is per-lamp RGB only. Intensity is validated and dropped, exactly as
  `frame.rs::FrameStore` drops it.
