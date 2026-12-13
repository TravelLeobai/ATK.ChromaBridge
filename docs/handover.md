# Handover: state at 2026-12-14 08:20

Written because the session budget ran out mid-task. Read this before touching the
driver toolchain; everything here cost hours to learn once.

## Where the project actually stands

| Milestone | State | Evidence |
|---|---|---|
| M1 build a real driver | **done** | `drivers/ATK.VirtualLampArray/package/` holds `.sys` (44032 B, `subsystem Native`, x64), `.inf`, `.cat`; InfVerif and Inf2Cat both report zero errors and zero warnings |
| M2 load the driver legally | **blocked** | needs signing; the user has not authorised test signing, and the session rules forbid enabling it unilaterally |
| M3 standard LampArray write reaches the Rust engine | not started | this is the next real milestone; it validates the VHF device from the Windows side |
| M4 Chroma App lists the device as a lighting target | not started | depends on M2 and M3 |
| M5–M7 | not started | |

## Building the driver (this works; do not re-derive it)

`drivers/ATK.VirtualLampArray/build-with-ewdk.cmd` is the exact command line that
produced the first `.sys`. It encodes four things that each cost a round:

1. The EWDK ISO must be mounted from `D:\ewdk\EWDK_26100.iso`, and the file must be
   **exactly 20002537472 bytes**. A shorter file mounts and lists its directory tree
   fine, but every executable read fails with "not a valid Win32 application".
2. `Start-BitsTransfer -Asynchronous` does not write the file until
   `Complete-BitsTransfer` is called. The job can report 18.6 GB transferred while
   the destination is still a 1.3 GB stub.
3. `SetupBuildEnv.cmd` bails out at its first line if `WindowsSystemKit` is defined,
   and this shell inherits it. `vsdevcmd.bat` is broken inside this image
   (`Cannot find 'ext' folder`). The script therefore assembles PATH/INCLUDE/LIB by
   hand.
4. In cmd, `"...\BuildTools\"` turns the closing quote into an escape and splits the
   path. Keep variables free of trailing backslashes, except `VCTargetsPath` and
   `WDKContentRoot`, which the property sheets concatenate and which must end in one
   — pass those as environment variables, never through `/p:`.

Two switches in that script are **not** shippable and are there only to get a first
build: `/p:SpectreMitigation=false` and `/p:EnableTestSign=false /p:SignMode=Off`.

Inf2Cat lives at `bin\10.0.26100.0\x86\Inf2Cat.exe` in this kit, not under x64.
The package INF carries `DriverVer = 01/01/2026` because a later date is rejected as
postdated.

## What a real compiler found that tests never could

- 20 call sites spelled `WdfSpinlockAcquire`; the API is `WdfSpinLockAcquire`
  (capital L). C4013 only says "undefined, assuming extern returning int", which in
  a driver means twenty calls running on the wrong calling convention.
- `ATK.VirtualLampArray.vcxproj` line 3 had `--` inside an XML comment, which is
  illegal; MSBuild refused to load the project at all.
- The INF `Signature` had become `" NT$"` because an earlier PowerShell edit expanded
  `$Windows` to nothing, and `[Strings]` was missing `DiskName` and
  `SPSVCINST_ASSOCSERVICE`. Editing UTF-16 INFs through PowerShell double-quoted
  strings is how that happens.

## The Chroma question

The goal stays: Chroma Studio effects reach the ATK board. Two findings from this
session, one of which was wrong and got corrected:

- `C:\Program Files (x86)\Razer Chroma SDK\Devices.xml` is a whitelist keyed by
  Razer's own product ids, each mapping to a Razer plugin DLL, with no LampArray
  entries.
- `RzChromaSDK64.dll` exports only Init/CreateEffect/SetEffect/QueryDevice style
  functions — nothing that reads back what Studio is currently showing.

I first concluded from those two that the route was dead. That was too strong: the
SDK's device table is not the whole of Chroma App's discovery, and Razer's developer
docs list **USB-HID LampArray devices** as a supported category, while Microsoft
documents VHF as a legitimate LampArray implementation.

The intended path is therefore: Chroma App acts as the Windows Dynamic Lighting
ambient controller, and Windows pushes colours down to our VHF device. Nothing reads
Razer's internals.

The single open question is narrower now: **will Razer accept a software VHF
LampArray, as opposed to real USB LampArray hardware?** That can only be answered by
loading the driver and watching, not by reading files.

## What the next session should do first

1. Get a decision on signing. Without it M2 cannot start and M3–M5 stay theoretical.
2. If signing is still unavailable, implement M3's Rust side against the existing
   `WindowsDriverTransport` and `LampArrayFrames`, and finish the Overlapped /
   cancellation path that `windows_transport.rs` currently does without. A closed
   `DeviceIoControl` on a hung driver blocks the lighting thread; the synchronous
   version is a bring-up choice, not a shipping one.
3. Do not re-litigate the toolchain. Use `build-with-ewdk.cmd`.

## Numbers worth not re-deriving

- 240 Rust tests pass across the workspace.
- `FrameLayout` guarantees a frame holds exactly the physical LED count (126); the
  252 bug is gone and is pinned by a test.
- `WriteGate` refuses continuous output unless a colour write is known to be
  volatile; an unverified board is never written to.
- Driver ioctl failures are classified Benign / Recoverable / Fatal; an empty ring
  returns `NotFound` and does **not** kill the session.
