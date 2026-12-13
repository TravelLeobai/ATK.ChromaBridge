/* ATK.ChromaBridge -- HID LampArray wire format, implementation.
 *
 * Portable C: no Windows headers, no allocations, no locks.  The driver calls
 * these functions with its own buffers; the tests call them with vectors.
 *
 * Every offset is bounds-checked before it is dereferenced.  A host that sends a
 * malformed report gets an error code, never a read past the end of the buffer.
 */

#include "AtkLampProtocol.h"

/* ------------------------------------------------------------------------- */
/* Little-endian helpers                                                     */
/* ------------------------------------------------------------------------- */

static atk_u16 atk_rd_u16(const atk_u8* p)
{
    return (atk_u16)((atk_u16)p[0] | ((atk_u16)p[1] << 8));
}

static void atk_wr_u16(atk_u8* p, atk_u16 value)
{
    p[0] = (atk_u8)(value & 0xFFu);
    p[1] = (atk_u8)((value >> 8) & 0xFFu);
}

static void atk_wr_u32(atk_u8* p, atk_u32 value)
{
    p[0] = (atk_u8)(value & 0xFFu);
    p[1] = (atk_u8)((value >> 8) & 0xFFu);
    p[2] = (atk_u8)((value >> 16) & 0xFFu);
    p[3] = (atk_u8)((value >> 24) & 0xFFu);
}

/* ------------------------------------------------------------------------- */
/* Geometry                                                                  */
/* ------------------------------------------------------------------------- */

atk_u16 AtkNormaliseLampCount(atk_u16 lampCount)
{
    if (lampCount == ATK_LAMP_COUNT_63)
    {
        return ATK_LAMP_COUNT_63;
    }
    if (lampCount == ATK_LAMP_COUNT_126)
    {
        return ATK_LAMP_COUNT_126;
    }
    return 0;
}

const ATK_LAMP_GEOMETRY* AtkLampTable(atk_u16 lampCount)
{
    if (lampCount == ATK_LAMP_COUNT_63)
    {
        return AtkLampTable63;
    }
    if (lampCount == ATK_LAMP_COUNT_126)
    {
        return AtkLampTable126;
    }
    return (const ATK_LAMP_GEOMETRY*)0;
}

const ATK_LAMP_GEOMETRY* AtkLampGeometry(atk_u16 lampCount, atk_u16 lampId)
{
    const ATK_LAMP_GEOMETRY* table = AtkLampTable(lampCount);

    if (table == (const ATK_LAMP_GEOMETRY*)0 || lampId >= lampCount)
    {
        return (const ATK_LAMP_GEOMETRY*)0;
    }
    return &table[lampId];
}

/* ------------------------------------------------------------------------- */
/* Decoding                                                                  */
/* ------------------------------------------------------------------------- */

static int atk_fail(ATK_REPORT_DECODED* out, int status)
{
    out->Status = status;
    return status;
}

static int atk_decode_multi(
    const atk_u8*       body,
    atk_u32             bodyLen,
    atk_u32             prefix,      /* 1 when the buffer carried the report ID */
    atk_u16             lampCount,
    int                 layout,
    ATK_REPORT_DECODED* out)
{
    atk_u32 count;
    atk_u32 needBody;
    atk_u32 index;

    if (bodyLen < 2u)
    {
        out->Needed = 2u + prefix;
        out->Got    = bodyLen + prefix;
        return atk_fail(out, ATK_STATUS_ERR_TRUNCATED);
    }

    count = (atk_u32)body[1];
    if (count > ATK_MULTI_UPDATE_SLOTS)
    {
        out->BadCount = count;
        out->Slots    = ATK_MULTI_UPDATE_SLOTS;
        return atk_fail(out, ATK_STATUS_ERR_TOO_MANY_LAMPS);
    }

    needBody = 2u + count * ATK_LAMP_ENTRY_BYTES;
    if (bodyLen < needBody)
    {
        out->Needed = needBody + prefix;
        out->Got    = bodyLen + prefix;
        return atk_fail(out, ATK_STATUS_ERR_TRUNCATED);
    }

    out->Kind     = ATK_UPDATE_KIND_MULTI;
    out->Complete = (body[0] & 0x01u) ? 1 : 0;

    if (layout == ATK_LAYOUT_GROUPED)
    {
        /* descriptor/ declares 32 lamp IDs, then 32 reds, 32 greens, 32 blues,
         * 32 intensities -- parallel arrays, not one record per lamp. */
        atk_u32 reds   = 2u + count * 2u;
        atk_u32 greens = reds + count;
        atk_u32 blues  = greens + count;
        atk_u32 intens = blues + count;

        for (index = 0; index < count; index++)
        {
            atk_u16 lampId = atk_rd_u16(body + 2u + index * 2u);
            if (lampId >= lampCount)
            {
                out->BadLamp = lampId;
                return atk_fail(out, ATK_STATUS_ERR_LAMP_OUT_OF_RANGE);
            }
            out->Lamps[index].LampId    = lampId;
            out->Lamps[index].Red       = body[reds + index];
            out->Lamps[index].Green     = body[greens + index];
            out->Lamps[index].Blue      = body[blues + index];
            out->Lamps[index].Intensity = body[intens + index];
        }
    }
    else
    {
        /* protocol.rs: one 6-byte record per lamp. */
        for (index = 0; index < count; index++)
        {
            const atk_u8* entry = body + 2u + index * ATK_LAMP_ENTRY_BYTES;
            atk_u16 lampId = atk_rd_u16(entry);
            if (lampId >= lampCount)
            {
                out->BadLamp = lampId;
                return atk_fail(out, ATK_STATUS_ERR_LAMP_OUT_OF_RANGE);
            }
            out->Lamps[index].LampId    = lampId;
            out->Lamps[index].Red       = entry[2];
            out->Lamps[index].Green     = entry[3];
            out->Lamps[index].Blue      = entry[4];
            out->Lamps[index].Intensity = entry[5];
        }
    }

    out->LampCount = count;
    out->Status    = ATK_STATUS_OK;
    return ATK_STATUS_OK;
}

static int atk_decode_range(
    const atk_u8*       body,
    atk_u32             bodyLen,
    atk_u32             prefix,
    atk_u16             lampCount,
    ATK_REPORT_DECODED* out)
{
    /* flags(1) + start(2) + end(2) + r + g + b = 8; the intensity channel the
     * descriptor declares makes 9.  protocol.rs only demands 8 but then reads
     * byte 8, which is why this decoder demands the byte it reads. */
    const atk_u32 needBody = 8u;
    atk_u16 start;
    atk_u16 end;
    atk_u16 lamp;
    atk_u8  red;
    atk_u8  green;
    atk_u8  blue;
    atk_u8  intensity;
    atk_u32 index;

    if (bodyLen < 3u)
    {
        out->Needed = 3u + prefix;
        out->Got    = bodyLen + prefix;
        return atk_fail(out, ATK_STATUS_ERR_TRUNCATED);
    }
    if (bodyLen < needBody)
    {
        out->Needed = needBody + prefix;
        out->Got    = bodyLen + prefix;
        return atk_fail(out, ATK_STATUS_ERR_TRUNCATED);
    }
    start     = atk_rd_u16(body + 1u);
    end       = atk_rd_u16(body + 3u);
    red       = body[5];
    green     = body[6];
    blue      = body[7];
    intensity = (bodyLen >= 9u) ? body[8] : 255u;

    if (start > end || end >= lampCount)
    {
        out->BadStart = start;
        out->BadEnd   = end;
        return atk_fail(out, ATK_STATUS_ERR_BAD_RANGE);
    }

    out->Kind     = ATK_UPDATE_KIND_RANGE;
    out->Complete = (body[0] & 0x01u) ? 1 : 0;

    index = 0;
    for (lamp = start; lamp <= end; lamp++)
    {
        /* end < lampCount <= ATK_LAMP_MAX, so index cannot overflow Lamps[]. */
        out->Lamps[index].LampId    = lamp;
        out->Lamps[index].Red       = red;
        out->Lamps[index].Green     = green;
        out->Lamps[index].Blue      = blue;
        out->Lamps[index].Intensity = intensity;
        index++;
    }

    out->LampCount = index;
    out->Status    = ATK_STATUS_OK;
    return ATK_STATUS_OK;
}

static int atk_decode_control(
    const atk_u8*       body,
    atk_u32             bodyLen,
    atk_u32             prefix,
    ATK_REPORT_DECODED* out)
{
    if (bodyLen < 1u)
    {
        out->Needed = 1u + prefix;
        out->Got    = bodyLen + prefix;
        return atk_fail(out, ATK_STATUS_ERR_TRUNCATED);
    }

    out->Kind       = ATK_UPDATE_KIND_MULTI;  /* not used for control */
    out->Autonomous = (body[0] & 0x01u) ? 1 : 0;
    out->LampCount  = 0u;
    out->Status     = ATK_STATUS_OK;
    return ATK_STATUS_OK;
}

int AtkDecodeOutputReport(
    const atk_u8*       buffer,
    atk_u32             length,
    atk_u32             reportId,
    int                 idPrefixed,
    atk_u16             lampCount,
    int                 layout,
    ATK_REPORT_DECODED* out)
{
    const atk_u8* body;
    atk_u32       bodyLen;
    atk_u32       prefix;
    atk_u32       id;

    if (out == (ATK_REPORT_DECODED*)0)
    {
        return ATK_STATUS_ERR_INVALID_ARGUMENT;
    }

    out->Status     = ATK_STATUS_OK;
    out->Kind       = ATK_UPDATE_KIND_MULTI;
    out->Complete   = 0;
    out->Autonomous = 0;
    out->Needed     = 0u;
    out->Got        = 0u;
    out->BadLamp    = 0u;
    out->BadStart   = 0u;
    out->BadEnd     = 0u;
    out->BadCount   = 0u;
    out->Slots      = 0u;
    out->Register   = 0u;
    out->LampCount  = 0u;

    if (buffer == (const atk_u8*)0 || length == 0u)
    {
        return atk_fail(out, ATK_STATUS_ERR_EMPTY);
    }

    if (idPrefixed)
    {
        id      = (atk_u32)buffer[0];
        body    = buffer + 1;
        bodyLen = length - 1u;
        prefix  = 1u;
    }
    else
    {
        id      = reportId;
        body    = buffer;
        bodyLen = length;
        prefix  = 0u;
    }

    if (lampCount == 0u)
    {
        return atk_fail(out, ATK_STATUS_ERR_INVALID_ARGUMENT);
    }

    switch (id)
    {
    case ATK_REPORT_ID_MULTI_UPDATE:
        return atk_decode_multi(body, bodyLen, prefix, lampCount, layout, out);

    case ATK_REPORT_ID_RANGE_UPDATE:
        return atk_decode_range(body, bodyLen, prefix, lampCount, out);

    case ATK_REPORT_ID_CONTROL:
        return atk_decode_control(body, bodyLen, prefix, out);

    default:
        out->Register = id;
        return atk_fail(out, ATK_STATUS_ERR_UNKNOWN_REPORT);
    }
}

int AtkDecodeAttributesRequest(
    const atk_u8* buffer,
    atk_u32       length,
    int           idPrefixed,
    atk_u16       lampCount,
    atk_u16*      lampId)
{
    const atk_u8* body;
    atk_u32       bodyLen;
    atk_u16       value;

    if (buffer == (const atk_u8*)0 || lampId == (atk_u16*)0)
    {
        return ATK_STATUS_ERR_INVALID_ARGUMENT;
    }

    if (idPrefixed)
    {
        if (length == 0u)
        {
            return ATK_STATUS_ERR_EMPTY;
        }
        if (buffer[0] != ATK_REPORT_ID_ATTRIBUTES_REQUEST)
        {
            return ATK_STATUS_ERR_UNKNOWN_REPORT;
        }
        body    = buffer + 1;
        bodyLen = length - 1u;
    }
    else
    {
        body    = buffer;
        bodyLen = length;
    }

    if (bodyLen < 2u)
    {
        return ATK_STATUS_ERR_TRUNCATED;
    }

    value = atk_rd_u16(body);
    if (value >= lampCount)
    {
        return ATK_STATUS_ERR_LAMP_OUT_OF_RANGE;
    }

    *lampId = value;
    return ATK_STATUS_OK;
}

/* ------------------------------------------------------------------------- */
/* Encoding                                                                  */
/* ------------------------------------------------------------------------- */

atk_u32 AtkBuildAttributesReport(
    atk_u8*                     buffer,
    atk_u32                     capacity,
    const ATK_ARRAY_ATTRIBUTES* attributes,
    atk_u32                     extraPad)
{
    atk_u32 total;

    if (buffer == (atk_u8*)0 || attributes == (const ATK_ARRAY_ATTRIBUTES*)0)
    {
        return 0u;
    }

    total = ATK_ATTRIBUTES_REPORT_BYTES + extraPad;
    if (capacity < total)
    {
        return 0u;
    }

    buffer[0] = ATK_REPORT_ID_ATTRIBUTES;
    atk_wr_u16(buffer + 1, attributes->LampCount);
    atk_wr_u32(buffer + 3, attributes->WidthUm);
    atk_wr_u32(buffer + 7, attributes->HeightUm);
    atk_wr_u32(buffer + 11, attributes->DepthUm);
    buffer[15] = attributes->Kind;
    atk_wr_u32(buffer + 16, attributes->MinUpdateIntervalUs);
    if (extraPad >= 1u)
    {
        buffer[20] = 0u;
    }
    return total;
}

atk_u32 AtkBuildAttributesResponse(
    atk_u8*                  buffer,
    atk_u32                  capacity,
    atk_u16                  lampId,
    const ATK_LAMP_GEOMETRY* lamp,
    atk_u32                  updateLatencyUs)
{
    if (buffer == (atk_u8*)0 || lamp == (const ATK_LAMP_GEOMETRY*)0)
    {
        return 0u;
    }
    if (capacity < ATK_ATTRIBUTES_RESPONSE_BYTES)
    {
        return 0u;
    }

    buffer[0] = ATK_REPORT_ID_ATTRIBUTES_RESPONSE;
    atk_wr_u16(buffer + 1, lampId);
    atk_wr_u32(buffer + 3, (atk_u32)lamp->X);
    atk_wr_u32(buffer + 7, (atk_u32)lamp->Y);
    atk_wr_u32(buffer + 11, (atk_u32)lamp->Z);
    atk_wr_u16(buffer + 15, lamp->Purposes);
    atk_wr_u32(buffer + 17, updateLatencyUs);
    atk_wr_u16(buffer + 21, lamp->InputBinding);
    return ATK_ATTRIBUTES_RESPONSE_BYTES;
}

atk_u32 AtkBuildControlReport(atk_u8* buffer, atk_u32 capacity, int autonomous)
{
    if (buffer == (atk_u8*)0 || capacity < ATK_CONTROL_REPORT_BYTES)
    {
        return 0u;
    }
    buffer[0] = ATK_REPORT_ID_CONTROL;
    buffer[1] = autonomous ? 1u : 0u;
    return ATK_CONTROL_REPORT_BYTES;
}

atk_u32 AtkBuildMultiUpdateReport(
    atk_u8*               buffer,
    atk_u32               capacity,
    const ATK_LAMP_VALUE* lamps,
    atk_u32               count,
    int                   complete)
{
    atk_u32 total;
    atk_u32 index;

    if (buffer == (atk_u8*)0 || count > ATK_MULTI_UPDATE_SLOTS)
    {
        return 0u;
    }
    if (count != 0u && lamps == (const ATK_LAMP_VALUE*)0)
    {
        return 0u;
    }

    total = 3u + count * ATK_LAMP_ENTRY_BYTES;
    if (capacity < total)
    {
        return 0u;
    }

    buffer[0] = ATK_REPORT_ID_MULTI_UPDATE;
    buffer[1] = complete ? 1u : 0u;
    buffer[2] = (atk_u8)count;

    for (index = 0; index < count; index++)
    {
        atk_u8* entry = buffer + 3u + index * ATK_LAMP_ENTRY_BYTES;
        atk_wr_u16(entry, lamps[index].LampId);
        entry[2] = lamps[index].Red;
        entry[3] = lamps[index].Green;
        entry[4] = lamps[index].Blue;
        entry[5] = lamps[index].Intensity;
    }
    return total;
}
