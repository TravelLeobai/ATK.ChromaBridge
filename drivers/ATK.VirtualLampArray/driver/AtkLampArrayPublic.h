/* ATK.ChromaBridge -- public interface of the virtual LampArray driver.
 *
 * Include this from user mode (it pulls in <winioctl.h> for CTL_CODE) or from
 * the driver.  The structures live in AtkLampArrayIoctl.h so they can also be
 * compiled by the tests without any Windows header.
 *
 * ---------------------------------------------------------------------------
 * Device identity, and why it is legitimate
 * ---------------------------------------------------------------------------
 * This driver is a *software* device.  It does not pretend to be any physical
 * peripheral and it does not borrow anyone's identifiers:
 *
 *   * the device node is root-enumerated from the hardware ID in the INF,
 *     ROOT\ATKChromaLampArray -- the documented way for a driver to expose a
 *     device that is not attached to a bus;
 *   * the virtual HID device VHF creates uses VendorID 0x0000 and ProductID
 *     0x0000, i.e. "no vendor", and never a Razer VID/PID or any other
 *     registered vendor's identifier;
 *   * the container ID is a fixed GUID owned by this project
 *     (ATK_VLAMP_CONTAINER_GUID), declared both in the INF and in the
 *     VHF_CONFIG, so the device is one stable "thing" to Windows across
 *     reboots, reinstalls and topology switches;
 *   * the human-readable name, "ATK FUZZY63 V2 - Chroma Bridge" (with an em
 *     dash in the INF), is this project's own product name.
 *
 * What this driver does *not* do is as important: it exposes the lighting
 * collection only.  There is no keyboard collection, no button usage page and
 * no input report in the report descriptor, so installing it cannot make the
 * machine believe a keyboard is present.
 */

#ifndef ATK_LAMP_ARRAY_PUBLIC_H
#define ATK_LAMP_ARRAY_PUBLIC_H

#include "AtkLampArrayIoctl.h"

#ifndef _KERNEL_MODE
#include <windows.h>
#include <winioctl.h>
#endif

#ifdef __cplusplus
extern "C" {
#endif

/* {8E7A1B4C-3D2F-4A5B-9C61-7F0D2E5A9B31}
 * The control interface a user-mode consumer opens.  Fixed for the lifetime of
 * the product: it is how the bridge finds the device, so it must never change. */
/* Declared as static const data rather than through DEFINE_GUID: DEFINE_GUID
 * needs INITGUID in exactly one translation unit, which is one more thing to get
 * wrong between the driver and each tool that includes this header. */
static const GUID ATK_VLAMP_DEVICE_INTERFACE_GUID =
    { 0x8E7A1B4C, 0x3D2F, 0x4A5B, { 0x9C, 0x61, 0x7F, 0x0D, 0x2E, 0x5A, 0x9B, 0x31 } };

/* {F3A2C7D1-5B84-4E96-8C27-6D1F9A3B5E02}
 * The container ID.  Declared in the INF (ContainerID value under the device's
 * hardware key) and again in VHF_CONFIG.ContainerID for the virtual HID child,
 * so both nodes end up in one container that never changes.  A random per-install
 * container would make Windows treat every reinstall as a new device, which
 * breaks per-device settings in Dynamic Lighting. */
static const GUID ATK_VLAMP_CONTAINER_GUID =
    { 0xF3A2C7D1, 0x5B84, 0x4E96, { 0x8C, 0x27, 0x6D, 0x1F, 0x9A, 0x3B, 0x5E, 0x02 } };

/* {B1D6F1A2-7C34-4E58-A9F1-3D8B5C2E7A90}
 * The setup class this driver installs into (see the INF).  A dedicated class
 * keeps the device out of HIDClass/System in Device Manager. */
static const GUID ATK_VLAMP_SETUP_CLASS_GUID =
    { 0xB1D6F1A2, 0x7C34, 0x4E58, { 0xA9, 0xF1, 0x3D, 0x8B, 0x5C, 0x2E, 0x7A, 0x90 } };

/* ------------------------------------------------------------------------- */
/* IOCTLs                                                                    */
/* ------------------------------------------------------------------------- */

#define ATK_VLAMP_DEVICE_TYPE FILE_DEVICE_UNKNOWN

/* Method buffered everywhere: the buffers are small (a frame is ~400 bytes) and
 * the caller's buffer must never be dereferenced directly from kernel mode. */

/* Out: ATK_VLAMP_DEVICE_INFO.  Nothing about the current frame. */
#define IOCTL_ATK_VLAMP_GET_INFO \
    CTL_CODE(ATK_VLAMP_DEVICE_TYPE, 0x800, METHOD_BUFFERED, FILE_READ_DATA)

/* Out: ATK_VLAMP_FRAME.  Non-destructive snapshot of the latest committed frame.
 * FrameValid == 0 before the first commit; always returns STATUS_SUCCESS. */
#define IOCTL_ATK_VLAMP_GET_FRAME \
    CTL_CODE(ATK_VLAMP_DEVICE_TYPE, 0x801, METHOD_BUFFERED, FILE_READ_DATA)

/* Out: ATK_VLAMP_STATE.  Counters only; does not consume a frame. */
#define IOCTL_ATK_VLAMP_GET_STATE \
    CTL_CODE(ATK_VLAMP_DEVICE_TYPE, 0x802, METHOD_BUFFERED, FILE_READ_DATA)

/* Deprecated in ABI v2: returns STATUS_NOT_SUPPORTED. */
#define IOCTL_ATK_VLAMP_SET_AUTONOMOUS \
    CTL_CODE(ATK_VLAMP_DEVICE_TYPE, 0x803, METHOD_BUFFERED, FILE_WRITE_DATA)

/* Deprecated in ABI v2: returns STATUS_NOT_SUPPORTED. */
#define IOCTL_ATK_VLAMP_SET_TOPOLOGY \
    CTL_CODE(ATK_VLAMP_DEVICE_TYPE, 0x804, METHOD_BUFFERED, FILE_WRITE_DATA)

/* Out: the raw report descriptor bytes.  Diagnostic only; the HID stack gets
 * the same bytes through VHF. */
#define IOCTL_ATK_VLAMP_GET_DESCRIPTOR \
    CTL_CODE(ATK_VLAMP_DEVICE_TYPE, 0x805, METHOD_BUFFERED, FILE_READ_DATA)

/* Out: ATK_VLAMP_VHF_DIAGNOSTICS.  Read-only counters from the VHF callbacks:
 * how many GetFeature/SetFeature/WriteReport requests arrived, the last report
 * id, buffer length and completion status.  Used to tell "the request never
 * reached the driver" from "it arrived and got stuck".  Does not take
 * FrameLock, so it still answers while a callback is stuck. */
#define IOCTL_ATK_VLAMP_GET_DIAGNOSTICS \
    CTL_CODE(ATK_VLAMP_DEVICE_TYPE, 0x806, METHOD_BUFFERED, FILE_READ_DATA)

#ifdef __cplusplus
}
#endif

#endif /* ATK_LAMP_ARRAY_PUBLIC_H */
