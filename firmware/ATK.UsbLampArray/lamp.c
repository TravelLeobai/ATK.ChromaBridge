#include "lamp.h"
#include "AtkLampProtocol.h"
#include <string.h>

static const ATK_ARRAY_ATTRIBUTES attrs = {
    63, ATK_LAMP_ARRAY_BOUNDING_WIDTH_UM, ATK_LAMP_ARRAY_BOUNDING_HEIGHT_UM,
    ATK_LAMP_ARRAY_BOUNDING_DEPTH_UM, ATK_LAMP_ARRAY_KIND_KEYBOARD,
    ATK_LAMP_ARRAY_MIN_UPDATE_INTERVAL_US
};
static atk_u16 cursor;
static uint8_t rgb[189], staging[189], valid, autonomous, discard;
static uint32_t seq, rejected, updates;
static ATK_REPORT_DECODED frame;

void lamp_reset(void) {
    cursor = seq = rejected = updates = valid = discard = 0;
    autonomous = 1;
    memset(rgb,0,sizeof rgb);
    memset(staging,0,sizeof staging);
}

// TinyUSB removes the report ID on the control endpoint.
uint16_t lamp_get(uint8_t id,uint8_t *data,uint16_t cap) {
    uint8_t buf[32];
    unsigned n = 0;
    if (id == 1) n = AtkBuildAttributesReport(buf,sizeof buf,&attrs,0);
    if (id == 3) n = AtkBuildAttributesResponse(buf,sizeof buf,cursor,&AtkLampTable63[cursor],1000);
    if (id == 6) n = AtkBuildControlReport(buf,sizeof buf,autonomous);
    if (!n || n-1 > cap) return 0;
    if (id == 3) cursor = (cursor+1)%63;
    memcpy(data,buf+1,n-1);
    return n-1;
}

void lamp_set(uint8_t id,const uint8_t *data,uint16_t len) {
    if (id == 2) {
        atk_u16 next;
        if (AtkDecodeAttributesRequest(data,len,0,63,&next) == ATK_STATUS_OK) cursor = next;
        else rejected++;
        return;
    }
    if (id < 4 || id > 6 || (id == 5 && len < 9) ||
        AtkDecodeOutputReport(data,len,id,0,63,ATK_LAYOUT_GROUPED,&frame) != ATK_STATUS_OK) {
        rejected++;
        discard = 1;
        valid = 0;
        return;
    }
    if (id == 6) {
        autonomous = frame.Autonomous;
        if (autonomous) {
            valid = discard = 0;
            memset(rgb,0,sizeof rgb);
            memset(staging,0,sizeof staging);
        }
        return;
    }
    updates++;
    if (discard) {
        if (frame.Complete) {
            memcpy(staging,rgb,sizeof rgb);
            discard = 0;
        }
        return;
    }
    for (unsigned i=0;i<frame.LampCount;i++) {
        ATK_LAMP_VALUE v = frame.Lamps[i];
        uint8_t *p = staging + 3*v.LampId;
        p[0] = v.Intensity ? v.Red : 0;
        p[1] = v.Intensity ? v.Green : 0;
        p[2] = v.Intensity ? v.Blue : 0;
    }
    if (frame.Complete) {
        memcpy(rgb,staging,sizeof rgb);
        seq++;
        valid = 1;
    }
}

// RP2040 is little endian. All callbacks run on the same USB task.
void snapshot(uint8_t *out) {
    memcpy(out,"ATK1",4);
    out[4]=63; out[5]=valid; out[6]=autonomous; out[7]=0;
    memcpy(out+8,&seq,4);
    memcpy(out+12,&updates,4);
    memcpy(out+16,&rejected,4);
    memcpy(out+20,rgb,sizeof rgb);
}
