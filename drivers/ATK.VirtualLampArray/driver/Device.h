/* ATK.ChromaBridge -- device context and internal interfaces. */

#ifndef ATK_VLAMP_DEVICE_H
#define ATK_VLAMP_DEVICE_H

#include <ntddk.h>
#include <wdf.h>
#include <vhf.h>

#define ATK_LAMPARRAY_DESCRIPTOR_VARIANT ATK_LAMPARRAY_DESCRIPTOR_VARIANT_NOPAD
#include "AtkLampArrayReportDescriptor.h"
#include "AtkLampProtocol.h"
#include "AtkLampArrayIoctl.h"
#include "AtkLampArrayPublic.h"

/* ------------------------------------------------------------------------- */
/* Build-time defaults                                                       */
/* ------------------------------------------------------------------------- */

/* Lamp count the device starts with.  Both values are legal at any time; the
 * report descriptor is identical for 63 and 126 lamps, so switching does not
 * re-enumerate the HID device. */
#define ATK_VLAMP_DEFAULT_LAMP_COUNT ATK_LAMP_COUNT_63

/* How a multi-update report is packed.
 *
 * ATK_LAYOUT_GROUPED is what the report descriptor in descriptor/ declares, and
 * what a real HID host sends: 32 lamp IDs, then 32 reds, then 32 greens, and so
 * on.  A HID report packs repeated fields as one array per usage, so the grouped
 * layout is the only one the descriptor can describe. */

/* Identity of the virtual HID device.  VendorID 0x0000 / ProductID 0x0000 is
 * "no vendor": this driver must not borrow any real vendor's identifiers. */
#define ATK_VLAMP_VENDOR_ID      0x0000
#define ATK_VLAMP_PRODUCT_ID     0x0000
#define ATK_VLAMP_VERSION_NUMBER 0x0100

/* The product name.  \u2014 is the em dash; keeping it an escape means this file
 * stays ASCII and cannot be broken by a code-page round trip. */
#define ATK_VLAMP_PRODUCT_NAME L"ATK FUZZY63 V2 \u2014 Chroma Bridge"

/* One extra byte at the end of feature report 1 while the descriptor carries the
 * pad byte descriptor.rs adds (see descriptor/README.md). */
#if ATK_LAMPARRAY_DESCRIPTOR_VARIANT == ATK_LAMPARRAY_DESCRIPTOR_VARIANT_NOPAD
#define ATK_VLAMP_ATTRIBUTES_EXTRA_PAD 0u
#else
#define ATK_VLAMP_ATTRIBUTES_EXTRA_PAD 1u
#endif

/* ------------------------------------------------------------------------- */
/* Frame queue                                                               */
/* ------------------------------------------------------------------------- */

/* One committed frame.  A bounded ring, never a blocking handoff: the HID thread
 * that writes a report must never wait for a user-mode reader, so the producer
 * overwrites the oldest unread frame and counts the loss. */
typedef struct _ATK_VLAMP_RING_ENTRY
{
    atk_u32 Sequence;
    atk_u32 Flags;
    atk_u64 Timestamp100ns;
    atk_u16 LampCount;
    atk_u8  Autonomous;
    atk_u8  Reserved;
    atk_u8  Colours[ATK_LAMP_MAX * 3];
} ATK_VLAMP_RING_ENTRY;

/* ------------------------------------------------------------------------- */
/* Device context                                                            */
/* ------------------------------------------------------------------------- */

typedef struct _DEVICE_CONTEXT
{
    WDFDEVICE  Device;
    VHFHANDLE  VhfHandle;
    WDFSPINLOCK FrameLock;

    /* Topology */
    atk_u16 LampCount;
    atk_u16 TopologyKind;
    atk_u32 TopologyVersion;
    int     ReportIdPrefixed;      /* learned from the first report we decode */

    /* ABI v2 epoch & state tracking */
    atk_u32 DeviceEpoch;
    atk_u32 StateSequence;
    atk_u16 ControlState;
    atk_u8  FrameValid;

    /* Frames: staging is being written, committed is the last finished frame.
     * Mirrors frame.rs: staging -> committed on LampUpdateComplete, and the ring
     * is the "delivered" side. */
    atk_u8  Staging[ATK_LAMP_MAX * 3];
    atk_u8  Committed[ATK_LAMP_MAX * 3];
    atk_u32 LatestFlags;
    atk_u64 LatestTimestamp100ns;
    atk_u16 LatestLampCount;

    atk_u8  Autonomous;
    atk_u8  BatchOpen;
    atk_u16 PendingLampId;

    /* Counters */
    atk_u32 Commits;
    atk_u32 PartialBatches;
    atk_u32 DroppedFrames;
    atk_u32 Rejected;
    atk_u32 LastRejectedReportId;
    long    LastRejectedStatus;

    /* VHF diagnostics: written from the callbacks, read through
     * IOCTL_ATK_VLAMP_GET_DIAGNOSTICS.  Long, so InterlockedIncrement can use
     * them; nothing here is guarded by FrameLock on purpose. */
    volatile LONG VhfSequence;
    volatile LONG VhfGetFeatureCount;
    volatile LONG VhfSetFeatureCount;
    volatile LONG VhfWriteReportCount;
    LONG           VhfLastReportId;
    LONG           VhfLastBufferLength;
    LONG           VhfLastCompletionStatus;
    LONG           VhfLastVhfReturnStatus;
    LONG           VhfLastStage;

    /* Ring */
    atk_u32 Sequence;
    atk_u32 RingHead;
    atk_u32 RingTail;
    atk_u32 RingCount;
    ATK_VLAMP_RING_ENTRY Ring[ATK_VLAMP_RING_SLOTS];

    /* Non-paged copy of the report descriptor handed to VHF; VHF may read it at
     * DISPATCH_LEVEL for as long as the handle lives. */
    atk_u8 ReportDescriptor[ATK_LAMPARRAY_REPORT_DESCRIPTOR_LENGTH];
} DEVICE_CONTEXT, *PDEVICE_CONTEXT;

WDF_DECLARE_CONTEXT_TYPE_WITH_NAME(DEVICE_CONTEXT, AtkVlampGetContext)

/* ------------------------------------------------------------------------- */
/* Interfaces between the .c files                                           */
/* ------------------------------------------------------------------------- */

/* VhfBridge.c */
NTSTATUS AtkVlampVhfStart(_In_ PDEVICE_CONTEXT Context);
VOID     AtkVlampVhfStop(_In_ PDEVICE_CONTEXT Context);

/* Device.c -- called from the VHF callbacks.
 *
 * buffer      report bytes as received
 * length      bytes in buffer
 * reportId    the ID VHF reported for this packet
 * idPrefixed  1 when buffer[0] is the report ID
 *
 * Returns STATUS_SUCCESS, or STATUS_INVALID_PARAMETER for a report that is
 * malformed, truncated, out of range or of an unknown type.  Never blocks. */
NTSTATUS AtkVlampHandleOutputReport(
    _In_ PDEVICE_CONTEXT Context,
    _In_reads_bytes_(Length) const atk_u8* Buffer,
    _In_ atk_u32 Length,
    _In_ atk_u32 ReportId,
    _In_ int     IdPrefixed);

/* Geometry and attributes for the current topology, used by the feature callbacks. */
ATK_ARRAY_ATTRIBUTES AtkVlampCurrentAttributes(_In_ PDEVICE_CONTEXT Context);

#endif /* ATK_VLAMP_DEVICE_H */
