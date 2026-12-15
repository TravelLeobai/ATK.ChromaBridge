/* ATK.ChromaBridge -- the VHF side: one virtual HID device, no input reports.
 *
 * VHF does not route HID traffic through our IO queues; it calls the operation
 * callbacks below with a HID_XFER_PACKET.  That is the whole reason this driver
 * can stay small: an output report arrives as a function call, is decoded, is
 * applied, and is completed before it returns.  There is no IRP to pend, no
 * queue to drain and nothing that can block the HID thread when no user-mode
 * reader exists.
 *
 * Report IDs handled here (descriptor/README.md has the byte layout):
 *   feature 1  LampArrayAttributes        -> read-only, built from the topology
 *   feature 2  LampAttributesRequest      -> remembers which lamp is asked about
 *   feature 3  LampAttributesResponse     -> geometry of that lamp
 *   output  4  LampMultiUpdate            -> frame data
 *   output  5  LampRangeUpdate            -> frame data
 *   output  6  LampArrayControl           -> AutonomousMode
 */

#include "Device.h"

#ifdef ALLOC_PRAGMA
#pragma alloc_text (PAGE, AtkVlampVhfStart)
#pragma alloc_text (PAGE, AtkVlampVhfStop)
#endif

/* The latency the device claims for a lamp update: what the bridge needs to get
 * a committed frame to the controller, in microseconds. */
#define ATK_VLAMP_UPDATE_LATENCY_US 1000u

static VOID AtkVlampComplete(_In_ PDEVICE_CONTEXT Context, _In_ VHFOPERATIONHANDLE Operation, _In_ NTSTATUS Status)
{
    NTSTATUS completed;

    if (Context != NULL) {
        InterlockedExchange(&Context->VhfLastCompletionStatus, (LONG)Status);
        InterlockedIncrement(&Context->VhfSequence);
        InterlockedExchange(&Context->VhfLastStage, 2);
    }
    /* VhfAsyncOperationComplete is the only way VHF learns the operation is
     * done; ignoring its return would hang the caller's IOCTL. */
    completed = VhfAsyncOperationComplete(Operation, Status);
    if (Context != NULL) {
        InterlockedExchange(&Context->VhfLastVhfReturnStatus, (LONG)completed);
        InterlockedExchange(&Context->VhfLastStage, 3);
    }
}

static UCHAR AtkVlampPacketReportId(_In_ PHID_XFER_PACKET Packet)
{
    if (Packet->reportId != 0) {
        return Packet->reportId;
    }
    if (Packet->reportBuffer != NULL && Packet->reportBufferLen >= 1u) {
        return Packet->reportBuffer[0];
    }
    return 0;
}

/* GET_FEATURE: we fill the caller's buffer and report how much we used. */
static VOID AtkVlampVhfGetFeature(
    _In_ PVOID ClientContext,
    _In_ VHFOPERATIONHANDLE VhfOperationHandle,
    _In_opt_ PVOID VhfOperationContext,
    _In_ PHID_XFER_PACKET HidTransferPacket)
{
    PDEVICE_CONTEXT context = (PDEVICE_CONTEXT)ClientContext;
    NTSTATUS status = STATUS_INVALID_PARAMETER;
    UCHAR reportId;

    UNREFERENCED_PARAMETER(VhfOperationContext);

    if (context != NULL) {
        InterlockedIncrement(&context->VhfGetFeatureCount);
        if (HidTransferPacket != NULL) {
            InterlockedExchange(&context->VhfLastReportId,
                                 (LONG)AtkVlampPacketReportId(HidTransferPacket));
            InterlockedExchange(&context->VhfLastBufferLength,
                                 (LONG)HidTransferPacket->reportBufferLen);
        }
        InterlockedExchange(&context->VhfLastStage, 1);
    }

    if (context == NULL || HidTransferPacket == NULL ||
        HidTransferPacket->reportBuffer == NULL || HidTransferPacket->reportBufferLen == 0u) {
        AtkVlampComplete(context, VhfOperationHandle, STATUS_INVALID_PARAMETER);
        return;
    }

    reportId = AtkVlampPacketReportId(HidTransferPacket);

    switch (reportId)
    {
    case ATK_REPORT_ID_ATTRIBUTES:
    {
        ATK_ARRAY_ATTRIBUTES attributes = AtkVlampCurrentAttributes(context);
        atk_u32 built = AtkBuildAttributesReport(
            HidTransferPacket->reportBuffer,
            HidTransferPacket->reportBufferLen,
            &attributes,
            ATK_VLAMP_ATTRIBUTES_EXTRA_PAD);

        if (built == 0u) {
            status = STATUS_BUFFER_TOO_SMALL;
        } else {
            HidTransferPacket->reportBufferLen = built;
            status = STATUS_SUCCESS;
        }
        break;
    }

    case ATK_REPORT_ID_ATTRIBUTES_RESPONSE:
    {
        atk_u16 lampId;
        const ATK_LAMP_GEOMETRY* lamp;
        atk_u32 built;

        WdfSpinLockAcquire(context->FrameLock);
        lampId = context->PendingLampId;
        WdfSpinLockRelease(context->FrameLock);

        lamp = AtkLampGeometry(context->LampCount, lampId);
        if (lamp == NULL) {
            status = STATUS_INVALID_PARAMETER;   /* no request was made first */
            break;
        }

        built = AtkBuildAttributesResponse(
            HidTransferPacket->reportBuffer,
            HidTransferPacket->reportBufferLen,
            lampId,
            lamp,
            ATK_VLAMP_UPDATE_LATENCY_US);

        if (built == 0u) {
            status = STATUS_BUFFER_TOO_SMALL;
        } else {
            HidTransferPacket->reportBufferLen = built;
            status = STATUS_SUCCESS;

            /* Windows reads the lamp table as a loop: one SetFeature(2) to
             * choose a starting lamp, then GetFeature(3) repeatedly and expect
             * the next lamp each time. The reference implementation advances
             * the cursor after every answer and wraps to 0 past the last lamp.
             * Returning the same lamp every time makes the caller's walk
             * never finish. */
            WdfSpinLockAcquire(context->FrameLock);
            if (context->LampCount > 0u) {
                atk_u16 next = (atk_u16)(lampId + 1u);
                context->PendingLampId = (next >= context->LampCount) ? 0u : next;
            }
            WdfSpinLockRelease(context->FrameLock);
        }
        break;
    }

    default:
        status = STATUS_INVALID_PARAMETER;
        break;
    }

    AtkVlampComplete(context, VhfOperationHandle, status);
}

/* SET_FEATURE: only LampAttributesRequest is writable, and all it says is
 * "tell me about lamp N". */
static VOID AtkVlampVhfSetFeature(
    _In_ PVOID ClientContext,
    _In_ VHFOPERATIONHANDLE VhfOperationHandle,
    _In_opt_ PVOID VhfOperationContext,
    _In_ PHID_XFER_PACKET HidTransferPacket)
{
    PDEVICE_CONTEXT context = (PDEVICE_CONTEXT)ClientContext;
    NTSTATUS status = STATUS_INVALID_PARAMETER;
    UCHAR reportId;

    UNREFERENCED_PARAMETER(VhfOperationContext);

    if (context != NULL) {
        InterlockedIncrement(&context->VhfSetFeatureCount);
        if (HidTransferPacket != NULL) {
            InterlockedExchange(&context->VhfLastReportId,
                                 (LONG)AtkVlampPacketReportId(HidTransferPacket));
            InterlockedExchange(&context->VhfLastBufferLength,
                                 (LONG)HidTransferPacket->reportBufferLen);
        }
        InterlockedExchange(&context->VhfLastStage, 1);
    }

    if (context == NULL || HidTransferPacket == NULL || HidTransferPacket->reportBuffer == NULL) {
        AtkVlampComplete(context, VhfOperationHandle, STATUS_INVALID_PARAMETER);
        return;
    }

    reportId = AtkVlampPacketReportId(HidTransferPacket);

    if (reportId == ATK_REPORT_ID_ATTRIBUTES_REQUEST) {
        int idPrefixed = (HidTransferPacket->reportBufferLen >= 3u &&
                          HidTransferPacket->reportBuffer[0] ==
                              ATK_REPORT_ID_ATTRIBUTES_REQUEST) ? 1 : 0;
        atk_u16 lampId = 0;

        if (AtkDecodeAttributesRequest(
                HidTransferPacket->reportBuffer,
                HidTransferPacket->reportBufferLen,
                idPrefixed,
                context->LampCount,
                &lampId) == ATK_STATUS_OK) {
            WdfSpinLockAcquire(context->FrameLock);
            context->PendingLampId = lampId;
            WdfSpinLockRelease(context->FrameLock);
            status = STATUS_SUCCESS;
        } else {
            /* The reference implementation resets the walk to lamp 0 when the
             * requested id is out of range. Leaving the old cursor behind would
             * continue from wherever the previous walk stopped. */
            WdfSpinLockAcquire(context->FrameLock);
            context->PendingLampId = 0u;
            WdfSpinLockRelease(context->FrameLock);
        }
    } else if (reportId == ATK_REPORT_ID_MULTI_UPDATE ||
               reportId == ATK_REPORT_ID_RANGE_UPDATE ||
               reportId == ATK_REPORT_ID_CONTROL) {
        status = AtkVlampHandleOutputReport(
            context,
            HidTransferPacket->reportBuffer,
            HidTransferPacket->reportBufferLen,
            (atk_u32)reportId,
            -1);
    }

    AtkVlampComplete(context, VhfOperationHandle, status);
}

/* WRITE_REPORT: the colour update path.  Decode, apply, complete -- in that
 * order and without waiting for anything. */
static VOID AtkVlampVhfWriteReport(
    _In_ PVOID ClientContext,
    _In_ VHFOPERATIONHANDLE VhfOperationHandle,
    _In_opt_ PVOID VhfOperationContext,
    _In_ PHID_XFER_PACKET HidTransferPacket)
{
    PDEVICE_CONTEXT context = (PDEVICE_CONTEXT)ClientContext;
    NTSTATUS status;

    UNREFERENCED_PARAMETER(VhfOperationContext);

    if (context != NULL) {
        InterlockedIncrement(&context->VhfWriteReportCount);
        if (HidTransferPacket != NULL) {
            InterlockedExchange(&context->VhfLastReportId,
                                 (LONG)AtkVlampPacketReportId(HidTransferPacket));
            InterlockedExchange(&context->VhfLastBufferLength,
                                 (LONG)HidTransferPacket->reportBufferLen);
        }
        InterlockedExchange(&context->VhfLastStage, 1);
    }

    if (context == NULL || HidTransferPacket == NULL || HidTransferPacket->reportBuffer == NULL) {
        AtkVlampComplete(context, VhfOperationHandle, STATUS_INVALID_PARAMETER);
        return;
    }

    status = AtkVlampHandleOutputReport(
        context,
        HidTransferPacket->reportBuffer,
        HidTransferPacket->reportBufferLen,
        (atk_u32)HidTransferPacket->reportId,
        -1);   /* decide from the packet itself whether the ID leads the buffer */

    AtkVlampComplete(context, VhfOperationHandle, status);
}

/* Called from inside VhfDelete; the handle is already being torn down, so only
 * forget it. */
static VOID AtkVlampVhfCleanup(_In_ PVOID ClientContext)
{
    PDEVICE_CONTEXT context = (PDEVICE_CONTEXT)ClientContext;

    if (context != NULL) {
        context->VhfHandle = NULL;
    }
}

NTSTATUS AtkVlampVhfStart(_In_ PDEVICE_CONTEXT Context)
{
    VHF_CONFIG config;
    NTSTATUS status;

    PAGED_CODE();

    /* The descriptor passed to VHF must stay readable for as long as the handle
     * lives, which is why the context carries its own non-paged copy. */
    VHF_CONFIG_INIT(
        &config,
        WdfDeviceWdmGetDeviceObject(Context->Device),
        (USHORT)ATK_LAMPARRAY_REPORT_DESCRIPTOR_LENGTH,
        Context->ReportDescriptor);

    /* "No vendor": a software device must not present anyone else's VID/PID. */
    config.VendorID      = ATK_VLAMP_VENDOR_ID;
    config.ProductID     = ATK_VLAMP_PRODUCT_ID;
    config.VersionNumber = ATK_VLAMP_VERSION_NUMBER;

    /* The container ID is what makes this one device rather than a new one on
     * every install; it matches the ContainerID value the INF writes. */
    config.ContainerID = ATK_VLAMP_CONTAINER_GUID;

    config.VhfClientContext    = Context;
    config.OperationContextSize = 0;

    config.EvtVhfAsyncOperationGetFeature = AtkVlampVhfGetFeature;
    config.EvtVhfAsyncOperationSetFeature = AtkVlampVhfSetFeature;
    config.EvtVhfAsyncOperationWriteReport = AtkVlampVhfWriteReport;

    /* No input reports are declared, so nothing ever asks for one. */
    config.EvtVhfAsyncOperationGetInputReport = NULL;
    config.EvtVhfReadyForNextReadReport       = NULL;

    config.EvtVhfCleanup = AtkVlampVhfCleanup;

    status = VhfCreate(&config, &Context->VhfHandle);
    if (!NT_SUCCESS(status)) {
        Context->VhfHandle = NULL;
        return status;
    }

    status = VhfStart(Context->VhfHandle);
    if (!NT_SUCCESS(status)) {
        VhfDelete(Context->VhfHandle, TRUE);
        Context->VhfHandle = NULL;
    }
    return status;
}

VOID AtkVlampVhfStop(_In_ PDEVICE_CONTEXT Context)
{
    PAGED_CODE();

    if (Context->VhfHandle != NULL) {
        VhfDelete(Context->VhfHandle, TRUE);
        Context->VhfHandle = NULL;
    }
}
