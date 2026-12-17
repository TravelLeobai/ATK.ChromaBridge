/* ATK.ChromaBridge -- HID LampArray wire format, in plain C.
 *
 * This file and AtkLampProtocol.c are deliberately free of every Windows and
 * KMDF header, because the same translation units are compiled by the driver
 * and by the host-side unit tests (tests/test_vectors.cpp).  That is the only
 * way a test vector can claim to test the code that actually runs in kernel
 * mode.
 *
 * Everything here mirrors native/crates/lamparray/src/{lib,protocol}.rs:
 *   usage IDs ................................ lib.rs     usage::*
 *   report IDs ............................... lib.rs     report_id::*
 *   report layouts and lengths ............... protocol.rs
 *   staging/committed/ring semantics ......... frame.rs
 * A comment on each declaration names its Rust counterpart.
 *
 * No colour maths, no effects, no protocol translation: decode, validate,
 * store, hand to user mode.
 */

#ifndef ATK_LAMP_PROTOCOL_H
#define ATK_LAMP_PROTOCOL_H

#include "AtkLampTopologyTable.h"

#ifdef __cplusplus
extern "C" {
#endif

/* ------------------------------------------------------------------------- */
/* Fixed-width types (no <stdint.h> in the kernel build path on older WDKs). */
/* ------------------------------------------------------------------------- */

typedef unsigned char      atk_u8;
typedef unsigned short     atk_u16;
typedef unsigned int       atk_u32;
typedef signed   int       atk_i32;
typedef unsigned long long atk_u64;

/* ------------------------------------------------------------------------- */
/* HID usage page and usage IDs -- lib.rs::USAGE_PAGE_LIGHTING, usage::*     */
/* ------------------------------------------------------------------------- */

#define ATK_HID_USAGE_PAGE_LIGHTING              0x59u

#define ATK_HID_USAGE_LAMP_ARRAY                 0x01u
#define ATK_HID_USAGE_LAMP_ARRAY_ATTRIBUTES_REPORT 0x02u
#define ATK_HID_USAGE_LAMP_COUNT                 0x03u
#define ATK_HID_USAGE_BOUNDING_BOX_WIDTH         0x04u
#define ATK_HID_USAGE_BOUNDING_BOX_HEIGHT        0x05u
#define ATK_HID_USAGE_BOUNDING_BOX_DEPTH         0x06u
#define ATK_HID_USAGE_LAMP_ARRAY_KIND            0x07u
#define ATK_HID_USAGE_MIN_UPDATE_INTERVAL        0x08u
#define ATK_HID_USAGE_LAMP_ATTRIBUTES_REQUEST_REPORT 0x20u
#define ATK_HID_USAGE_LAMP_ID                    0x21u
#define ATK_HID_USAGE_LAMP_ATTRIBUTES_RESPONSE_REPORT 0x22u
#define ATK_HID_USAGE_POSITION_X                 0x23u
#define ATK_HID_USAGE_POSITION_Y                 0x24u
#define ATK_HID_USAGE_POSITION_Z                 0x25u
#define ATK_HID_USAGE_LAMP_PURPOSES              0x26u
#define ATK_HID_USAGE_UPDATE_LATENCY             0x27u
#define ATK_HID_USAGE_LAMP_MULTI_UPDATE_REPORT    0x50u
#define ATK_HID_USAGE_RED_UPDATE_CHANNEL         0x51u
#define ATK_HID_USAGE_GREEN_UPDATE_CHANNEL       0x52u
#define ATK_HID_USAGE_BLUE_UPDATE_CHANNEL        0x53u
#define ATK_HID_USAGE_INTENSITY_UPDATE_CHANNEL   0x54u
#define ATK_HID_USAGE_LAMP_UPDATE_FLAGS          0x55u
#define ATK_HID_USAGE_LAMP_RANGE_UPDATE_REPORT   0x60u
#define ATK_HID_USAGE_LAMP_ID_START              0x61u
#define ATK_HID_USAGE_LAMP_ID_END                0x62u
#define ATK_HID_USAGE_LAMP_ARRAY_CONTROL_REPORT  0x70u
#define ATK_HID_USAGE_AUTONOMOUS_MODE            0x71u
#define ATK_HID_USAGE_INPUT_BINDING              0x2Du

/* ------------------------------------------------------------------------- */
/* Report IDs -- lib.rs::report_id::*                                        */
/* ------------------------------------------------------------------------- */

#define ATK_REPORT_ID_ATTRIBUTES          0x01u
#define ATK_REPORT_ID_ATTRIBUTES_REQUEST  0x02u
#define ATK_REPORT_ID_ATTRIBUTES_RESPONSE 0x03u
#define ATK_REPORT_ID_MULTI_UPDATE        0x04u
#define ATK_REPORT_ID_RANGE_UPDATE        0x05u
#define ATK_REPORT_ID_CONTROL             0x06u

/* ------------------------------------------------------------------------- */
/* Report sizes -- protocol.rs                                               */
/* ------------------------------------------------------------------------- */

/* MULTI_UPDATE_SLOTS (matches Microsoft ArduinoHidForWindows 8-slot reference) */
#define ATK_MULTI_UPDATE_SLOTS      8u
/* LAMP_ENTRY_BYTES: lamp id (2) + r + g + b + intensity */
#define ATK_LAMP_ENTRY_BYTES         6u
/* MULTI_UPDATE_REPORT_BYTES: report id + count + flags + slots * entry */
#define ATK_MULTI_UPDATE_REPORT_BYTES \
    (1u + 1u + 1u + ATK_MULTI_UPDATE_SLOTS * ATK_LAMP_ENTRY_BYTES)   /* 51 */

#define ATK_ATTRIBUTES_REPORT_BYTES          23u  /* id + 22-byte MS payload */
#define ATK_ATTRIBUTES_REPORT_PAYLOAD_BYTES  22u
#define ATK_ATTRIBUTES_REQUEST_BYTES          3u
#define ATK_ATTRIBUTES_RESPONSE_BYTES        29u  /* id + 28-byte MS payload */
/* HUTRR84 3.2.5: Red/Green/Blue 255 + IntensityLevelCount 1 is "an RGB lamp that
 * supports 16,777,216 unique colors". Declaring 255 told Windows the lamp had
 * 255 levels of overall gain; Windows then normalised the colour and split the
 * brightness into the intensity channel (M3 2026-12-17: #500000 -> #ff0000). */
#define ATK_INTENSITY_LEVEL_COUNT             1u
/* id + flags + start(2) + end(2) + r + g + b + intensity = 10.
 * The old 9-byte minimum let a caller read the intensity byte from a buffer that
 * was never long enough. There is one length now, and it is this one. */
#define ATK_RANGE_UPDATE_REPORT_BYTES         10u
#define ATK_CONTROL_REPORT_BYTES              2u

/* ------------------------------------------------------------------------- */
/* Decoded report                                                            */
/* ------------------------------------------------------------------------- */

/* Mirrors ReportError in protocol.rs; the numeric values are part of the
 * driver/test ABI, so append only. */
typedef enum _ATK_REPORT_STATUS
{
    ATK_STATUS_OK = 0,
    ATK_STATUS_ERR_EMPTY = 1,
    ATK_STATUS_ERR_UNKNOWN_REPORT = 2,
    ATK_STATUS_ERR_TRUNCATED = 3,
    ATK_STATUS_ERR_LAMP_OUT_OF_RANGE = 4,
    ATK_STATUS_ERR_BAD_RANGE = 5,
    ATK_STATUS_ERR_TOO_MANY_LAMPS = 6,
    ATK_STATUS_ERR_INVALID_ARGUMENT = 7
} ATK_REPORT_STATUS;

#define ATK_UPDATE_KIND_MULTI 0
#define ATK_UPDATE_KIND_RANGE 1

/* How the host packs a multi-update report.  ABI v2 uses ATK_LAYOUT_GROUPED
 * exclusively on the wire, while ATK_LAYOUT_INTERLEAVED is retained for
 * historical test vectors. */
#define ATK_LAYOUT_INTERLEAVED 0
#define ATK_LAYOUT_GROUPED     1

typedef struct _ATK_LAMP_VALUE
{
    atk_u16 LampId;
    atk_u8  Red;
    atk_u8  Green;
    atk_u8  Blue;
    atk_u8  Intensity;
} ATK_LAMP_VALUE;

typedef struct _ATK_REPORT_DECODED
{
    int             Status;      /* ATK_REPORT_STATUS */
    int             Kind;        /* ATK_UPDATE_KIND_* */
    int             Complete;    /* LampUpdateFlags bit 0 -- LampUpdateComplete */
    int             Autonomous;  /* control report only */
    atk_u32         Needed;      /* ATK_STATUS_ERR_TRUNCATED: bytes required */
    atk_u32         Got;         /* ATK_STATUS_ERR_TRUNCATED: bytes supplied */
    atk_u32         BadLamp;     /* ATK_STATUS_ERR_LAMP_OUT_OF_RANGE */
    atk_u32         BadStart;    /* ATK_STATUS_ERR_BAD_RANGE */
    atk_u32         BadEnd;
    atk_u32         BadCount;    /* ATK_STATUS_ERR_TOO_MANY_LAMPS */
    atk_u32         Slots;       /* the contract limit that was exceeded */
    atk_u32         Register;    /* ATK_STATUS_ERR_UNKNOWN_REPORT: the id seen */
    atk_u32         LampCount;   /* entries filled in Lamps[] */
    ATK_LAMP_VALUE  Lamps[ATK_LAMP_MAX];
} ATK_REPORT_DECODED;

/* Static attributes the device answers feature report 1 with. */
typedef struct _ATK_ARRAY_ATTRIBUTES
{
    atk_u16 LampCount;
    atk_u32 WidthUm;
    atk_u32 HeightUm;
    atk_u32 DepthUm;
    atk_u8  Kind;
    atk_u32 MinUpdateIntervalUs;
} ATK_ARRAY_ATTRIBUTES;

/* ------------------------------------------------------------------------- */
/* Decoders                                                                  */
/* ------------------------------------------------------------------------- */

/* Decode an output report (multi-update, range-update or control).
 *
 * buffer      bytes as received, including the report ID when idPrefixed is 1
 * length      bytes in buffer
 * reportId    the report ID the transport reported (HID_XFER_PACKET.reportId)
 * idPrefixed  1 when buffer[0] is the report ID, 0 when it is the first field
 * lampCount   the device's own lamp count; indices >= lampCount are rejected
 * layout      ATK_LAYOUT_GROUPED (retained for signature compatibility; only grouped is supported)
 * out         filled in; out->Status is the return value
 *
 * Never reads past buffer[length]; every offset is checked before use.
 */
int AtkDecodeOutputReport(
    const atk_u8*       buffer,
    atk_u32             length,
    atk_u32             reportId,
    int                 idPrefixed,
    atk_u16             lampCount,
    int                 layout,
    ATK_REPORT_DECODED* out);

/* Decode the LampAttributesRequest feature report (report ID 2). */
int AtkDecodeAttributesRequest(
    const atk_u8* buffer,
    atk_u32       length,
    int           idPrefixed,
    atk_u16       lampCount,
    atk_u16*      lampId);

/* ------------------------------------------------------------------------- */
/* Encoders -- byte-identical to protocol.rs                                 */
/* ------------------------------------------------------------------------- */

/* LampArrayAttributesReport (feature report 1).
 *
 * protocol.rs writes 20 bytes including the report ID.  The descriptor as
 * written by descriptor.rs declares one extra payload byte, so a host asks for
 * 21; extraPad (0 or 1) appends that byte and the first 20 stay identical.
 * Returns the number of bytes written, or 0 when capacity is too small. */
atk_u32 AtkBuildAttributesReport(
    atk_u8*                     buffer,
    atk_u32                     capacity,
    const ATK_ARRAY_ATTRIBUTES* attributes,
    atk_u32                     extraPad);

/* LampAttributesResponse (feature report 3), 23 bytes. */
atk_u32 AtkBuildAttributesResponse(
    atk_u8*                  buffer,
    atk_u32                  capacity,
    atk_u16                  lampId,
    const ATK_LAMP_GEOMETRY* lamp,
    atk_u32                  updateLatencyUs);

/* LampArrayControlReport (output report 6), 2 bytes -- for tests and tools. */
atk_u32 AtkBuildControlReport(atk_u8* buffer, atk_u32 capacity, int autonomous);

/* Multi-update report, built the way protocol.rs::encode_multi_update does
 * (interleaved).  Used by the tests to generate vectors. */
atk_u32 AtkBuildMultiUpdateReport(
    atk_u8*             buffer,
    atk_u32             capacity,
    const ATK_LAMP_VALUE* lamps,
    atk_u32             count,
    int                 complete);

/* ------------------------------------------------------------------------- */
/* Geometry lookup                                                           */
/* ------------------------------------------------------------------------- */

/* The geometry table for 63 or 126 lamps, or 0 for any other count. */
const ATK_LAMP_GEOMETRY* AtkLampTable(atk_u16 lampCount);

/* One lamp of that table, or 0 when the index is out of range. */
const ATK_LAMP_GEOMETRY* AtkLampGeometry(atk_u16 lampCount, atk_u16 lampId);

/* ATK_LAMP_COUNT_63 or ATK_LAMP_COUNT_126, else 0. */
atk_u16 AtkNormaliseLampCount(atk_u16 lampCount);

#ifdef __cplusplus
}
#endif

#endif /* ATK_LAMP_PROTOCOL_H */
