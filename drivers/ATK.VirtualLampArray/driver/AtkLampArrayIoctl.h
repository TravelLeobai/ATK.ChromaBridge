/* ATK.ChromaBridge -- the user-mode <-> driver ABI.
 *
 * Plain C types only, no Windows headers, so the host-side tests can assert the
 * layout as well as the driver can.  AtkLampArrayPublic.h adds the GUID and the
 * IOCTL codes on top of this file.
 *
 * The contract is deliberately narrow: the driver owns the HID transport and a
 * bounded frame queue, and nothing else.  A consumer reads the current colour
 * frame and the counters; it never has to parse HID reports and the driver never
 * has to know what an effect is.
 */

#ifndef ATK_LAMP_ARRAY_IOCTL_H
#define ATK_LAMP_ARRAY_IOCTL_H

#ifdef __cplusplus
extern "C" {
#endif

/* Bump this whenever a structure below changes shape.  A mismatch is refused
 * with STATUS_REVISION_MISMATCH instead of being read at the wrong offsets. */
#define ATK_VLAMP_ABI_VERSION 2u

#define ATK_VLAMP_MAX_LAMPS   126u
#define ATK_VLAMP_RING_SLOTS    8u

/* TopologyKind, mirroring topology.rs::TopologyKind */
#define ATK_VLAMP_TOPOLOGY_KEYBOARD_63 0u
#define ATK_VLAMP_TOPOLOGY_DUAL_LED_126 1u

/* ATK_VLAMP_FRAME.Flags */
#define ATK_VLAMP_FRAME_COMPLETE      0x00000001u  /* LampUpdateComplete was set */
#define ATK_VLAMP_FRAME_AFTER_PARTIAL 0x00000002u  /* a batch was open before it */
#define ATK_VLAMP_FRAME_AUTONOMOUS    0x00000004u  /* host had AutonomousMode on */

typedef struct _ATK_VLAMP_DEVICE_INFO
{
    unsigned long  Size;                    /* out: sizeof(ATK_VLAMP_DEVICE_INFO) */
    unsigned long  AbiVersion;              /* out */
    unsigned short LampCount;               /* out: 63 or 126 */
    unsigned short TopologyKind;            /* out: ATK_VLAMP_TOPOLOGY_* */
    unsigned short ArrayKind;               /* out: LampArrayKind, 0x01 = keyboard */
    unsigned short AutonomousMode;          /* out: 0 or 1 */
    unsigned long  MinUpdateIntervalUs;     /* out: 33333 */
    long           BoundingWidthUm;         /* out: 315000 */
    long           BoundingHeightUm;        /* out: 130000 */
    long           BoundingDepthUm;         /* out: 20000 */
    unsigned long  CommittedFrames;         /* out: frames the host completed */
    unsigned long  DroppedFrames;           /* out: frames dropped because the
                                                   consumer was not reading */
    unsigned long  PartialBatches;          /* out: batches left open when the
                                                   next one started */
    unsigned long  RejectedReports;         /* out: reports refused as malformed */
    long           LastRejectedStatus;      /* out: NTSTATUS of the last refusal */
    unsigned long  LastRejectedReportId;    /* out: its report ID */
    unsigned long  PendingFrames;           /* out: frames waiting to be read */
} ATK_VLAMP_DEVICE_INFO;

typedef struct _ATK_VLAMP_FRAME
{
    unsigned long   Size;                   /* out: sizeof(ATK_VLAMP_FRAME) */
    unsigned long   AbiVersion;             /* out */
    unsigned long   DeviceEpoch;            /* out: monotonic per device instance, starts at 1 */
    unsigned long   FrameSequence;          /* out: monotonic per commit, starts at 1 (0 if !FrameValid) */
    unsigned long   StateSequence;          /* out: monotonic, starts at 1, increments on state/control/commit */
    unsigned long   TopologyVersion;        /* out: 1 (fixed per device instance) */
    unsigned long   Flags;                  /* out: ATK_VLAMP_FRAME_* */
    unsigned short  LampCount;              /* out */
    unsigned short  AutonomousMode;         /* out: 0 or 1 */
    unsigned short  ControlState;           /* out: control state (0 = host-driven, 1 = autonomous) */
    unsigned char   FrameValid;             /* out: 0 until first commit, 1 after */
    unsigned char   Reserved;               /* out: 0 */
    unsigned long long Timestamp100ns;      /* out: KeQueryInterruptTime() at commit (0 if !FrameValid) */
    unsigned char   Colours[ATK_VLAMP_MAX_LAMPS * 3];  /* out: R,G,B per lamp, lamp 0 first */
} ATK_VLAMP_FRAME;

typedef struct _ATK_VLAMP_STATE
{
    unsigned long  Size;                    /* out: sizeof(ATK_VLAMP_STATE) */
    unsigned long  AbiVersion;              /* out */
    unsigned long  CommittedFrames;
    unsigned long  DroppedFrames;
    unsigned long  PartialBatches;
    unsigned long  RejectedReports;
    unsigned long  PendingFrames;
    unsigned long  QueueCapacity;           /* out: ATK_VLAMP_RING_SLOTS */
    long           LastRejectedStatus;
    unsigned long  LastRejectedReportId;
    unsigned short LampCount;
    unsigned short AutonomousMode;
    unsigned short Reserved;                /* out: 0 (grouped is the only layout in ABI v2) */
    unsigned short DescriptorLength;        /* out: bytes of report descriptor */
} ATK_VLAMP_STATE;

typedef struct _ATK_VLAMP_SET_AUTONOMOUS
{
    unsigned long Size;                     /* in: sizeof(ATK_VLAMP_SET_AUTONOMOUS) */
    unsigned long AutonomousMode;           /* in: 0 or 1 */
} ATK_VLAMP_SET_AUTONOMOUS;

typedef struct _ATK_VLAMP_SET_TOPOLOGY
{
    unsigned long Size;                     /* in: sizeof(ATK_VLAMP_SET_TOPOLOGY) */
    unsigned long TopologyKind;             /* in: ATK_VLAMP_TOPOLOGY_* */
} ATK_VLAMP_SET_TOPOLOGY;

typedef struct _ATK_VLAMP_VHF_DIAGNOSTICS
{
    unsigned long Size;                /* out: sizeof(ATK_VLAMP_VHF_DIAGNOSTICS) */
    unsigned long Sequence;            /* out: last operation sequence number */
    unsigned long GetFeatureCount;     /* out: GetFeature callbacks entered */
    unsigned long SetFeatureCount;     /* out: SetFeature callbacks entered */
    unsigned long WriteReportCount;    /* out: WriteReport callbacks entered */
    unsigned long LastReportId;        /* out: report id of the last callback */
    unsigned long LastBufferLength;    /* out: buffer length of the last callback */
    long          LastCompletionStatus;/* out: NTSTATUS the driver completed with */
    long          LastVhfReturnStatus; /* out: NTSTATUS returned by VhfAsyncOperationComplete */
    unsigned long LastStage;           /* out: 0 none, 1 entered, 2 completed */
} ATK_VLAMP_VHF_DIAGNOSTICS;

#ifdef __cplusplus
}
#endif

#endif /* ATK_LAMP_ARRAY_IOCTL_H */
