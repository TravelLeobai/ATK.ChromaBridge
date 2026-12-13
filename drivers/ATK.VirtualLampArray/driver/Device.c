/* ATK.ChromaBridge -- KMDF glue for the virtual LampArray.
 *
 * What this file does:
 *   * creates the device object and the control interface;
 *   * owns the bounded frame queue and the staging/committed pair;
 *   * answers the six user-mode IOCTLs, validating every buffer length first;
 *   * hands output reports from VHF to the protocol decoder.
 *
 * What it deliberately does not do: no colour maths, no effects, no report
 * translation beyond the byte layout in AtkLampProtocol.c, and no blocking.  A
 * HID output report is applied and completed on the spot; if nobody is reading
 * frames, the oldest one is dropped and counted.
 */

#include "Device.h"

/* Forward declarations, because #pragma alloc_text has to see a declaration of
 * each function it moves before that function's definition.  The EVT_ macros
 * type-check these against the WDF signatures, which is most of the value. */
DRIVER_INITIALIZE DriverEntry;
EVT_WDF_DRIVER_DEVICE_ADD EvtAtkDeviceAdd;
EVT_WDF_OBJECT_CONTEXT_CLEANUP EvtAtkDeviceContextCleanup;
EVT_WDF_DEVICE_FILE_CREATE EvtAtkFileCreate;
EVT_WDF_FILE_CLOSE EvtAtkFileClose;
EVT_WDF_IO_QUEUE_IO_DEVICE_CONTROL EvtAtkIoDeviceControl;
EVT_WDF_IO_QUEUE_IO_WRITE EvtAtkIoWrite;

static atk_u16 AtkVlampReadRegistryUshort(_In_ WDFDEVICE Device, _In_ PCWSTR ValueName, _In_ atk_u16 Fallback);

#ifdef ALLOC_PRAGMA
#pragma alloc_text (PAGE, DriverEntry)
#pragma alloc_text (PAGE, EvtAtkDeviceAdd)
#pragma alloc_text (PAGE, EvtAtkDeviceContextCleanup)
#pragma alloc_text (PAGE, EvtAtkFileCreate)
#pragma alloc_text (PAGE, EvtAtkFileClose)
#pragma alloc_text (PAGE, AtkVlampReadRegistryUshort)
#endif

/* ------------------------------------------------------------------------- */
/* Helpers                                                                   */
/* ------------------------------------------------------------------------- */

static atk_u16 AtkVlampReadRegistryUshort(
    _In_ WDFDEVICE Device,
    _In_ PCWSTR ValueName,
    _In_ atk_u16 Fallback)
{
    WDFKEY key = NULL;
    ULONG value = 0;
    NTSTATUS status;

    PAGED_CODE();

    /* Values the INF writes into the device's key.  Absent is normal: the
     * build-time default then applies. */
    status = WdfDeviceOpenRegistryKey(
        Device, PLUGPLAY_REGKEY_DEVICE, KEY_READ, WDF_NO_OBJECT_ATTRIBUTES, &key);
    if (!NT_SUCCESS(status)) {
        return Fallback;
    }

    status = WdfRegistryQueryULong(key, ValueName, &value);
    WdfRegistryClose(key);
    if (!NT_SUCCESS(status)) {
        return Fallback;
    }
    return (atk_u16)(value & 0xFFFFul);
}

/* Push the committed frame onto the ring.  Caller holds FrameLock. */
static VOID AtkVlampPushFrameLocked(_In_ PDEVICE_CONTEXT Context, _In_ atk_u32 Flags)
{
    ATK_VLAMP_RING_ENTRY* entry;

    if (Context->RingCount == ATK_VLAMP_RING_SLOTS) {
        /* Full: overwrite the oldest unread frame.  The writer must not wait,
         * so loss is counted rather than avoided. */
        Context->RingTail = (Context->RingTail + 1) % ATK_VLAMP_RING_SLOTS;
        Context->RingCount--;
        Context->DroppedFrames++;
    }

    entry = &Context->Ring[Context->RingHead];
    Context->Sequence++;

    entry->Sequence        = Context->Sequence;
    entry->Flags           = Flags | ATK_VLAMP_FRAME_COMPLETE;
    entry->Timestamp100ns = (atk_u64)KeQueryInterruptTime();
    entry->LampCount      = Context->LampCount;
    entry->Autonomous      = Context->Autonomous;
    entry->Reserved        = 0;
    RtlCopyMemory(entry->Colours, Context->Committed, Context->LampCount * 3u);

    Context->RingHead = (Context->RingHead + 1) % ATK_VLAMP_RING_SLOTS;
    Context->RingCount++;
}

static VOID AtkVlampReject(
    _In_ PDEVICE_CONTEXT Context,
    _In_ atk_u32 ReportId,
    _In_ NTSTATUS Status)
{
    WdfSpinlockAcquire(Context->FrameLock);
    Context->Rejected++;
    Context->LastRejectedReportId = ReportId;
    Context->LastRejectedStatus   = (long)Status;
    WdfSpinlockRelease(Context->FrameLock);
}

/* ------------------------------------------------------------------------- */
/* Report intake                                                             */
/* ------------------------------------------------------------------------- */

NTSTATUS AtkVlampHandleOutputReport(
    _In_ PDEVICE_CONTEXT Context,
    _In_reads_bytes_(Length) const atk_u8* Buffer,
    _In_ atk_u32 Length,
    _In_ atk_u32 ReportId,
    _In_ int     IdPrefixed)
{
    ATK_REPORT_DECODED decoded;
    ATK_REPORT_STATUS status;
    atk_u32 index;
    atk_u32 effectiveId;

    if (Context == NULL) {
        return STATUS_INVALID_PARAMETER;
    }

    if (IdPrefixed < 0) {
        /* First packet: learn whether the transport hands us the report ID as
         * part of the buffer or out of band, and stay with that answer.  A
         * multi-update or control payload can never begin with its own report
         * ID (those first bytes are 0/1), so this is unambiguous in practice.
         * A zero report ID carries no information, so assume the ID is in the
         * buffer -- which is the layout protocol.rs uses everywhere. */
        if (ReportId == 0u) {
            IdPrefixed = 1;
        } else {
            IdPrefixed = (Buffer != NULL && Length >= 1u && Buffer[0] == (atk_u8)ReportId) ? 1 : 0;
        }
        Context->ReportIdPrefixed = IdPrefixed;
    } else {
        Context->ReportIdPrefixed = IdPrefixed;
    }

    effectiveId = (IdPrefixed && Buffer != NULL && Length >= 1u) ? (atk_u32)Buffer[0] : ReportId;

    status = (ATK_REPORT_STATUS)AtkDecodeOutputReport(
        Buffer, Length, ReportId, IdPrefixed, Context->LampCount, Context->ReportLayout, &decoded);

    if (status != ATK_STATUS_OK) {
        /* Every malformed report -- truncated, out of range, unknown ID -- is a
         * parameter error from the caller's point of view. */
        AtkVlampReject(Context, effectiveId, STATUS_INVALID_PARAMETER);
        return STATUS_INVALID_PARAMETER;
    }

    if (effectiveId == ATK_REPORT_ID_CONTROL) {
        WdfSpinlockAcquire(Context->FrameLock);
        Context->Autonomous = (atk_u8)(decoded.Autonomous ? 1 : 0);
        WdfSpinlockRelease(Context->FrameLock);
        return STATUS_SUCCESS;
    }

    WdfSpinlockAcquire(Context->FrameLock);

    for (index = 0; index < decoded.LampCount; index++) {
        atk_u16 lamp = decoded.Lamps[index].LampId;
        if (lamp >= Context->LampCount) {
            continue;  /* the decoder refuses these; belt and braces */
        }
        Context->Staging[(atk_u32)lamp * 3u + 0u] = decoded.Lamps[index].Red;
        Context->Staging[(atk_u32)lamp * 3u + 1u] = decoded.Lamps[index].Green;
        Context->Staging[(atk_u32)lamp * 3u + 2u] = decoded.Lamps[index].Blue;
    }

    if (decoded.Complete) {
        atk_u32 flags = 0;

        if (Context->BatchOpen) {
            Context->PartialBatches++;
            flags |= ATK_VLAMP_FRAME_AFTER_PARTIAL;
        }
        if (Context->Autonomous) {
            flags |= ATK_VLAMP_FRAME_AUTONOMOUS;
        }

        Context->BatchOpen = 0;
        RtlCopyMemory(Context->Committed, Context->Staging, Context->LampCount * 3u);
        Context->Commits++;
        AtkVlampPushFrameLocked(Context, flags);
    } else {
        if (Context->BatchOpen) {
            Context->PartialBatches++;
        }
        Context->BatchOpen = 1;
    }

    WdfSpinlockRelease(Context->FrameLock);
    return STATUS_SUCCESS;
}

ATK_ARRAY_ATTRIBUTES AtkVlampCurrentAttributes(_In_ PDEVICE_CONTEXT Context)
{
    ATK_ARRAY_ATTRIBUTES attributes;

    attributes.LampCount           = Context->LampCount;
    attributes.WidthUm             = (atk_u32)ATK_LAMP_ARRAY_BOUNDING_WIDTH_UM;
    attributes.HeightUm            = (atk_u32)ATK_LAMP_ARRAY_BOUNDING_HEIGHT_UM;
    attributes.DepthUm             = (atk_u32)ATK_LAMP_ARRAY_BOUNDING_DEPTH_UM;
    attributes.Kind                = (atk_u8)ATK_LAMP_ARRAY_KIND_KEYBOARD;
    attributes.MinUpdateIntervalUs = (atk_u32)ATK_LAMP_ARRAY_MIN_UPDATE_INTERVAL_US;
    return attributes;
}

/* ------------------------------------------------------------------------- */
/* IOCTL handlers                                                            */
/* ------------------------------------------------------------------------- */

static NTSTATUS AtkVlampIoctlGetInfo(
    _In_ PDEVICE_CONTEXT Context,
    _In_ WDFREQUEST Request,
    _In_ size_t OutputBufferLength,
    _Out_ size_t* Written)
{
    ATK_VLAMP_DEVICE_INFO* info = NULL;
    PVOID buffer = NULL;
    NTSTATUS status;

    if (OutputBufferLength < sizeof(ATK_VLAMP_DEVICE_INFO)) {
        return STATUS_INVALID_PARAMETER;
    }

    status = WdfRequestRetrieveOutputBuffer(Request, sizeof(ATK_VLAMP_DEVICE_INFO), &buffer, NULL);
    if (!NT_SUCCESS(status)) {
        return status;
    }

    info = (ATK_VLAMP_DEVICE_INFO*)buffer;

    RtlZeroMemory(info, sizeof(*info));
    info->Size             = sizeof(ATK_VLAMP_DEVICE_INFO);
    info->AbiVersion       = ATK_VLAMP_ABI_VERSION;
    info->LampCount        = Context->LampCount;
    info->TopologyKind     = Context->TopologyKind;
    info->ArrayKind        = (unsigned short)ATK_LAMP_ARRAY_KIND_KEYBOARD;
    info->MinUpdateIntervalUs = (unsigned long)ATK_LAMP_ARRAY_MIN_UPDATE_INTERVAL_US;
    info->BoundingWidthUm  = ATK_LAMP_ARRAY_BOUNDING_WIDTH_UM;
    info->BoundingHeightUm = ATK_LAMP_ARRAY_BOUNDING_HEIGHT_UM;
    info->BoundingDepthUm  = ATK_LAMP_ARRAY_BOUNDING_DEPTH_UM;

    WdfSpinlockAcquire(Context->FrameLock);
    info->AutonomousMode      = Context->Autonomous;
    info->CommittedFrames     = Context->Commits;
    info->DroppedFrames       = Context->DroppedFrames;
    info->PartialBatches      = Context->PartialBatches;
    info->RejectedReports     = Context->Rejected;
    info->LastRejectedStatus  = Context->LastRejectedStatus;
    info->LastRejectedReportId = Context->LastRejectedReportId;
    info->PendingFrames       = Context->RingCount;
    WdfSpinlockRelease(Context->FrameLock);

    *Written = sizeof(ATK_VLAMP_DEVICE_INFO);
    return STATUS_SUCCESS;
}

static NTSTATUS AtkVlampIoctlGetFrame(
    _In_ PDEVICE_CONTEXT Context,
    _In_ WDFREQUEST Request,
    _In_ size_t OutputBufferLength,
    _Out_ size_t* Written)
{
    ATK_VLAMP_FRAME* frame = NULL;
    ATK_VLAMP_RING_ENTRY entry;
    PVOID buffer = NULL;
    BOOLEAN haveFrame = FALSE;
    NTSTATUS status;

    if (OutputBufferLength < sizeof(ATK_VLAMP_FRAME)) {
        return STATUS_INVALID_PARAMETER;
    }

    status = WdfRequestRetrieveOutputBuffer(Request, sizeof(ATK_VLAMP_FRAME), &buffer, NULL);
    if (!NT_SUCCESS(status)) {
        return status;
    }

    frame = (ATK_VLAMP_FRAME*)buffer;

    RtlZeroMemory(&entry, sizeof(entry));

    /* Pop one frame.  Never waits: an empty queue is STATUS_NOT_FOUND, which the
     * consumer treats as "nothing new" and retries. */
    WdfSpinlockAcquire(Context->FrameLock);
    if (Context->RingCount > 0) {
        entry = Context->Ring[Context->RingTail];
        Context->RingTail = (Context->RingTail + 1) % ATK_VLAMP_RING_SLOTS;
        Context->RingCount--;
        haveFrame = TRUE;
    }
    WdfSpinlockRelease(Context->FrameLock);

    if (!haveFrame) {
        return STATUS_NOT_FOUND;
    }

    RtlZeroMemory(frame, sizeof(*frame));
    frame->Size             = sizeof(ATK_VLAMP_FRAME);
    frame->AbiVersion       = ATK_VLAMP_ABI_VERSION;
    frame->Sequence         = entry.Sequence;
    frame->Flags            = entry.Flags;
    frame->LampCount        = entry.LampCount;
    frame->AutonomousMode   = entry.Autonomous;
    frame->Timestamp100ns   = entry.Timestamp100ns;
    RtlCopyMemory(frame->Colours, entry.Colours, (size_t)entry.LampCount * 3u);

    *Written = sizeof(ATK_VLAMP_FRAME);
    return STATUS_SUCCESS;
}

static NTSTATUS AtkVlampIoctlGetState(
    _In_ PDEVICE_CONTEXT Context,
    _In_ WDFREQUEST Request,
    _In_ size_t OutputBufferLength,
    _Out_ size_t* Written)
{
    ATK_VLAMP_STATE* state = NULL;
    PVOID buffer = NULL;
    NTSTATUS status;

    if (OutputBufferLength < sizeof(ATK_VLAMP_STATE)) {
        return STATUS_INVALID_PARAMETER;
    }

    status = WdfRequestRetrieveOutputBuffer(Request, sizeof(ATK_VLAMP_STATE), &buffer, NULL);
    if (!NT_SUCCESS(status)) {
        return status;
    }

    state = (ATK_VLAMP_STATE*)buffer;

    RtlZeroMemory(state, sizeof(*state));
    state->Size         = sizeof(ATK_VLAMP_STATE);
    state->AbiVersion   = ATK_VLAMP_ABI_VERSION;
    state->QueueCapacity = ATK_VLAMP_RING_SLOTS;

    WdfSpinlockAcquire(Context->FrameLock);
    state->CommittedFrames     = Context->Commits;
    state->DroppedFrames       = Context->DroppedFrames;
    state->PartialBatches      = Context->PartialBatches;
    state->RejectedReports     = Context->Rejected;
    state->PendingFrames       = Context->RingCount;
    state->LastRejectedStatus  = Context->LastRejectedStatus;
    state->LastRejectedReportId = Context->LastRejectedReportId;
    state->AutonomousMode      = Context->Autonomous;
    WdfSpinlockRelease(Context->FrameLock);

    state->LampCount        = Context->LampCount;
    state->ReportLayout     = (unsigned short)Context->ReportLayout;
    state->DescriptorLength = (unsigned short)ATK_LAMPARRAY_REPORT_DESCRIPTOR_LENGTH;

    *Written = sizeof(ATK_VLAMP_STATE);
    return STATUS_SUCCESS;
}

static NTSTATUS AtkVlampIoctlSetAutonomous(
    _In_ PDEVICE_CONTEXT Context,
    _In_ WDFREQUEST Request,
    _In_ size_t InputBufferLength)
{
    ATK_VLAMP_SET_AUTONOMOUS* set = NULL;
    PVOID buffer = NULL;
    NTSTATUS status;

    if (InputBufferLength < sizeof(ATK_VLAMP_SET_AUTONOMOUS)) {
        return STATUS_INVALID_PARAMETER;
    }

    status = WdfRequestRetrieveInputBuffer(Request, sizeof(ATK_VLAMP_SET_AUTONOMOUS), &buffer, NULL);
    if (!NT_SUCCESS(status)) {
        return status;
    }

    set = (ATK_VLAMP_SET_AUTONOMOUS*)buffer;
    if (set->Size != sizeof(ATK_VLAMP_SET_AUTONOMOUS)) {
        return STATUS_REVISION_MISMATCH;
    }
    if (set->AutonomousMode > 1ul) {
        return STATUS_INVALID_PARAMETER;
    }

    WdfSpinlockAcquire(Context->FrameLock);
    Context->Autonomous = (atk_u8)set->AutonomousMode;
    WdfSpinlockRelease(Context->FrameLock);
    return STATUS_SUCCESS;
}

static NTSTATUS AtkVlampIoctlSetTopology(
    _In_ PDEVICE_CONTEXT Context,
    _In_ WDFREQUEST Request,
    _In_ size_t InputBufferLength)
{
    ATK_VLAMP_SET_TOPOLOGY* set = NULL;
    PVOID buffer = NULL;
    NTSTATUS status;
    atk_u16 lampCount;

    if (InputBufferLength < sizeof(ATK_VLAMP_SET_TOPOLOGY)) {
        return STATUS_INVALID_PARAMETER;
    }

    status = WdfRequestRetrieveInputBuffer(Request, sizeof(ATK_VLAMP_SET_TOPOLOGY), &buffer, NULL);
    if (!NT_SUCCESS(status)) {
        return status;
    }

    set = (ATK_VLAMP_SET_TOPOLOGY*)buffer;
    if (set->Size != sizeof(ATK_VLAMP_SET_TOPOLOGY)) {
        return STATUS_REVISION_MISMATCH;
    }

    if (set->TopologyKind == ATK_VLAMP_TOPOLOGY_KEYBOARD_63) {
        lampCount = ATK_LAMP_COUNT_63;
    } else if (set->TopologyKind == ATK_VLAMP_TOPOLOGY_DUAL_LED_126) {
        lampCount = ATK_LAMP_COUNT_126;
    } else {
        return STATUS_INVALID_PARAMETER;
    }

    WdfSpinlockAcquire(Context->FrameLock);
    Context->LampCount    = lampCount;
    Context->TopologyKind = (atk_u16)set->TopologyKind;
    Context->BatchOpen    = 0;
    Context->RingCount    = 0;
    Context->RingHead     = 0;
    Context->RingTail     = 0;
    RtlZeroMemory(Context->Staging, sizeof(Context->Staging));
    RtlZeroMemory(Context->Committed, sizeof(Context->Committed));
    WdfSpinlockRelease(Context->FrameLock);

    return STATUS_SUCCESS;
}

static NTSTATUS AtkVlampIoctlGetDescriptor(
    _In_ PDEVICE_CONTEXT Context,
    _In_ WDFREQUEST Request,
    _In_ size_t OutputBufferLength,
    _Out_ size_t* Written)
{
    PVOID buffer = NULL;
    NTSTATUS status;

    if (OutputBufferLength < ATK_LAMPARRAY_REPORT_DESCRIPTOR_LENGTH) {
        return STATUS_INVALID_PARAMETER;
    }

    status = WdfRequestRetrieveOutputBuffer(
        Request, ATK_LAMPARRAY_REPORT_DESCRIPTOR_LENGTH, &buffer, NULL);
    if (!NT_SUCCESS(status)) {
        return status;
    }

    RtlCopyMemory(buffer, Context->ReportDescriptor, ATK_LAMPARRAY_REPORT_DESCRIPTOR_LENGTH);
    *Written = ATK_LAMPARRAY_REPORT_DESCRIPTOR_LENGTH;
    return STATUS_SUCCESS;
}

/* ------------------------------------------------------------------------- */
/* Queue callbacks                                                           */
/* ------------------------------------------------------------------------- */

/* Runs at PASSIVE_LEVEL for our own IOCTLs and, for the HID packets VHF hands
 * us, at DISPATCH_LEVEL -- so no PAGED_CODE() here, and nothing that can block. */
VOID EvtAtkIoDeviceControl(
    _In_ WDFQUEUE Queue,
    _In_ WDFREQUEST Request,
    _In_ size_t OutputBufferLength,
    _In_ size_t InputBufferLength,
    _In_ ULONG IoControlCode)
{
    PDEVICE_CONTEXT context = AtkVlampGetContext(WdfIoQueueGetDevice(Queue));
    NTSTATUS status = STATUS_INVALID_DEVICE_REQUEST;
    size_t written = 0;

    switch (IoControlCode)
    {
    case IOCTL_ATK_VLAMP_GET_INFO:
        status = AtkVlampIoctlGetInfo(context, Request, OutputBufferLength, &written);
        break;

    case IOCTL_ATK_VLAMP_GET_FRAME:
        status = AtkVlampIoctlGetFrame(context, Request, OutputBufferLength, &written);
        break;

    case IOCTL_ATK_VLAMP_GET_STATE:
        status = AtkVlampIoctlGetState(context, Request, OutputBufferLength, &written);
        break;

    case IOCTL_ATK_VLAMP_SET_AUTONOMOUS:
        status = AtkVlampIoctlSetAutonomous(context, Request, InputBufferLength);
        break;

    case IOCTL_ATK_VLAMP_SET_TOPOLOGY:
        status = AtkVlampIoctlSetTopology(context, Request, InputBufferLength);
        break;

    case IOCTL_ATK_VLAMP_GET_DESCRIPTOR:
        status = AtkVlampIoctlGetDescriptor(context, Request, OutputBufferLength, &written);
        break;

    default:
        /* The HID IOCTLs never reach this queue: VHF delivers output and feature
         * reports through the callbacks registered in VhfBridge.c. */
        status = STATUS_INVALID_DEVICE_REQUEST;
        break;
    }

    WdfRequestCompleteWithInformation(Request, status, NT_SUCCESS(status) ? written : 0);
}

/* Fallback for an output report delivered as a plain write IRP rather than
 * through EvtVhfAsyncOperationWriteReport.  Same decoder, same non-blocking
 * behaviour, so whichever route the transport picks behaves identically. */
VOID EvtAtkIoWrite(
    _In_ WDFQUEUE Queue,
    _In_ WDFREQUEST Request,
    _In_ size_t Length)
{
    PDEVICE_CONTEXT context = AtkVlampGetContext(WdfIoQueueGetDevice(Queue));
    PVOID buffer = NULL;
    size_t available = 0;
    NTSTATUS status;

    UNREFERENCED_PARAMETER(Length);

    status = WdfRequestRetrieveInputBuffer(Request, 1, &buffer, &available);
    if (!NT_SUCCESS(status)) {
        WdfRequestCompleteWithInformation(Request, status, 0);
        return;
    }

    status = AtkVlampHandleOutputReport(
        context, (const atk_u8*)buffer, (atk_u32)available, 0, -1);

    WdfRequestCompleteWithInformation(Request, status, 0);
}

/* ------------------------------------------------------------------------- */
/* PnP and file objects                                                      */
/* ------------------------------------------------------------------------- */

VOID EvtAtkFileCreate(
    _In_ WDFDEVICE Device,
    _In_ WDFREQUEST Request,
    _In_ WDFFILEOBJECT FileObject)
{
    PAGED_CODE();
    UNREFERENCED_PARAMETER(Device);
    UNREFERENCED_PARAMETER(FileObject);

    WdfRequestComplete(Request, STATUS_SUCCESS);
}

VOID EvtAtkFileClose(
    _In_ WDFFILEOBJECT FileObject)
{
    PAGED_CODE();
    UNREFERENCED_PARAMETER(FileObject);

    /* Nothing per-handle: a consumer may come and go, the ring keeps the most
     * recent frames for whoever opens next. */
}

VOID EvtAtkDeviceContextCleanup(_In_ WDFOBJECT Object)
{
    WDFDEVICE device = (WDFDEVICE)Object;
    PDEVICE_CONTEXT context = AtkVlampGetContext(device);

    PAGED_CODE();

    /* Deleting the virtual device first means VHF can no longer call back into
     * callbacks that reference this context. */
    AtkVlampVhfStop(context);
}

NTSTATUS EvtAtkDeviceAdd(
    _In_ WDFDRIVER Driver,
    _Inout_ PWDFDEVICE_INIT DeviceInit)
{
    WDF_OBJECT_ATTRIBUTES attributes;
    WDF_OBJECT_ATTRIBUTES fileAttributes;
    WDF_OBJECT_ATTRIBUTES lockAttributes;
    WDF_FILEOBJECT_CONFIG fileConfig;
    WDF_IO_QUEUE_CONFIG queueConfig;
    WDF_PNPPOWER_EVENT_CALLBACKS pnpCallbacks;
    WDFQUEUE queue;
    WDFDEVICE device;
    PDEVICE_CONTEXT context;
    NTSTATUS status;
    atk_u16 configured;

    /* D:P -> DACL present, no SACL.  GA = generic all, GRGW = generic read and
     * write.  SY = LocalSystem, BA = Builtin\Administrators, WD = Everyone. */
    DECLARE_CONST_UNICODE_STRING(
        /* SYSTEM and administrators get full access; ordinary users get read only.
     *
     * This used to grant GRGW to WD (Everyone), which let any user on the
     * machine call SET_TOPOLOGY and change the lamp count, LED indexing and
     * kernel buffer sizing out from under a running Chroma session. The write
     * IOCTLs now need elevation, which is the right cost for a rare, structural
     * change. Reading frames - what the bridge does all day - stays unprivileged. */
    sddlString, L"D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GR;;;BU)");

    PAGED_CODE();

    UNREFERENCED_PARAMETER(Driver);

    WdfDeviceInitSetDeviceType(DeviceInit, FILE_DEVICE_UNKNOWN);
    WdfDeviceInitSetIoType(DeviceInit, WdfDeviceIoBuffered);
    WdfDeviceInitSetExclusive(DeviceInit, FALSE);

    /* The control interface exists so a normal user-mode bridge can drive the
     * lights; without an explicit descriptor a plain (non-elevated) caller gets
     * ACCESS_DENIED on CreateFile.  Read/write for everyone, full control for
     * SYSTEM and Administrators, and nothing here is a privilege: the worst a
     * caller can do is colour a lamp array. */
    status = WdfDeviceInitAssignSDDLString(DeviceInit, &sddlString);
    if (!NT_SUCCESS(status)) {
        return status;
    }

    WDF_PNPPOWER_EVENT_CALLBACKS_INIT(&pnpCallbacks);
    WdfDeviceInitSetPnpPowerEventCallbacks(DeviceInit, &pnpCallbacks);

    WDF_FILEOBJECT_CONFIG_INIT(
        &fileConfig, EvtAtkFileCreate, EvtAtkFileClose, WDF_NO_EVENT_CALLBACK);
    WDF_OBJECT_ATTRIBUTES_INIT(&fileAttributes);
    WdfDeviceInitSetFileObjectConfig(DeviceInit, &fileConfig, &fileAttributes);

    WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE(&attributes, DEVICE_CONTEXT);
    attributes.EvtCleanupCallback = EvtAtkDeviceContextCleanup;

    status = WdfDeviceCreate(&DeviceInit, &attributes, &device);
    if (!NT_SUCCESS(status)) {
        return status;
    }

    context = AtkVlampGetContext(device);
    context->Device = device;

    /* WDF zeroes the context; only the fields that need a non-zero value are set
     * here. */
    context->ReportLayout     = (int)AtkVlampReadRegistryUshort(
        device, L"ReportLayout", (atk_u16)ATK_VLAMP_DEFAULT_LAYOUT);
    if (context->ReportLayout != ATK_LAYOUT_GROUPED) {
        /* Never fall back to the interleaved layout. protocol.rs and the HID
         * descriptor both use grouped now, so an interleaved driver would
         * misparse every frame from a real host while each side's own tests
         * stayed green. A stale registry value is ignored, not obeyed. */
        context->ReportLayout = ATK_LAYOUT_GROUPED;
    }

    configured = AtkVlampReadRegistryUshort(
        device, L"LampCount", (atk_u16)ATK_VLAMP_DEFAULT_LAMP_COUNT);
    configured = AtkNormaliseLampCount(configured);
    if (configured == 0) {
        configured = ATK_LAMP_COUNT_63;
    }
    context->LampCount = configured;
    context->TopologyKind = (configured == ATK_LAMP_COUNT_126)
        ? (atk_u16)ATK_VLAMP_TOPOLOGY_DUAL_LED_126
        : (atk_u16)ATK_VLAMP_TOPOLOGY_KEYBOARD_63;
    context->ReportIdPrefixed = -1;   /* decided by the first report that arrives */

    RtlCopyMemory(
        context->ReportDescriptor,
        ATK_LAMPARRAY_REPORT_DESCRIPTOR,
        ATK_LAMPARRAY_REPORT_DESCRIPTOR_LENGTH);

    WDF_OBJECT_ATTRIBUTES_INIT(&lockAttributes);
    lockAttributes.ParentObject = device;
    status = WdfSpinLockCreate(&lockAttributes, &context->FrameLock);
    if (!NT_SUCCESS(status)) {
        return status;
    }

    status = WdfDeviceCreateDeviceInterface(
        device, &ATK_VLAMP_DEVICE_INTERFACE_GUID, NULL);
    if (!NT_SUCCESS(status)) {
        return status;
    }

    WDF_IO_QUEUE_CONFIG_INIT_DEFAULT_QUEUE(&queueConfig, WdfIoQueueDispatchParallel);
    queueConfig.PowerManaged      = WdfFalse;
    queueConfig.EvtIoDeviceControl = EvtAtkIoDeviceControl;
    queueConfig.EvtIoWrite         = EvtAtkIoWrite;

    status = WdfIoQueueCreate(device, &queueConfig, WDF_NO_OBJECT_ATTRIBUTES, &queue);
    if (!NT_SUCCESS(status)) {
        return status;
    }

    /* Last: once VHF is started the HID stack can deliver reports at any moment. */
    status = AtkVlampVhfStart(context);
    return status;
}

NTSTATUS DriverEntry(
    _In_ PDRIVER_OBJECT DriverObject,
    _In_ PUNICODE_STRING RegistryPath)
{
    WDF_DRIVER_CONFIG config;
    NTSTATUS status;

    PAGED_CODE();

    WDF_DRIVER_CONFIG_INIT(&config, EvtAtkDeviceAdd);

    status = WdfDriverCreate(
        DriverObject, RegistryPath, WDF_NO_OBJECT_ATTRIBUTES, &config, WDF_NO_HANDLE);
    return status;
}
