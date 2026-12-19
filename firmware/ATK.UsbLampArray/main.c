#include "pico/stdlib.h"
#include "pico/unique_id.h"
#include "tusb.h"
#include "lamp.h"
#define ATK_LAMPARRAY_DESCRIPTOR_VARIANT 1
#include "AtkLampArrayReportDescriptor.h"

// Local TinyUSB prototype IDs only. Replace before distribution.
static tusb_desc_device_t const dev = {
    .bLength=sizeof(tusb_desc_device_t), .bDescriptorType=TUSB_DESC_DEVICE,
    .bcdUSB=0x0200, .bMaxPacketSize0=64, .idVendor=0xcafe, .idProduct=0xa763,
    .bcdDevice=0x0100, .iManufacturer=1, .iProduct=2, .iSerialNumber=3,
    .bNumConfigurations=1
};
// Exclude the VHF-only 23 byte vendor output collection (report 7).
#define LIGHT_LEN (sizeof(AtkLampArrayReportDescriptorNoPad)-23)
static uint8_t const reader[] = {
    0x06,0x42,0xff, 0x09,1, 0xa1,1, 0x85,8, 0x09,2,
    0x15,0, 0x26,255,0, 0x75,8, 0x95,SNAP_SIZE, 0xb1,2, 0xc0
};
static uint8_t const config[] = {
    TUD_CONFIG_DESCRIPTOR(1,2,0,TUD_CONFIG_DESC_LEN+2*TUD_HID_DESC_LEN,0,100),
    TUD_HID_DESCRIPTOR(0,0,HID_ITF_PROTOCOL_NONE,LIGHT_LEN,0x81,64,8),
    TUD_HID_DESCRIPTOR(1,0,HID_ITF_PROTOCOL_NONE,sizeof reader,0x82,64,8)
};
uint8_t const *tud_descriptor_device_cb(void) { return (const uint8_t*)&dev; }
uint8_t const *tud_descriptor_configuration_cb(uint8_t index) { return index ? NULL : config; }
uint8_t const *tud_hid_descriptor_report_cb(uint8_t i) {
    return i ? reader : AtkLampArrayReportDescriptorNoPad;
}
static char serial[2*PICO_UNIQUE_BOARD_ID_SIZE_BYTES+1];
uint16_t const *tud_descriptor_string_cb(uint8_t i,uint16_t lang) {
    static uint16_t buf[32];
    static const char *strings[]={"","ATK Bridge Lab","ATK Chroma USB Bridge",serial};
    if (i>=4) return NULL;
    unsigned n=0;
    if (!i) buf[++n]=0x0409;
    else while (n<31 && strings[i][n]) {
        buf[n+1]=strings[i][n];
        n++;
    }
    buf[0]=(TUSB_DESC_STRING<<8)|(2*n+2);
    return buf;
}
uint16_t tud_hid_get_report_cb(uint8_t i,uint8_t id,hid_report_type_t type,uint8_t *buf,uint16_t n) {
    if (type!=HID_REPORT_TYPE_FEATURE) return 0;
    if (!i) return lamp_get(id,buf,n);
    if (i!=1 || id!=8 || n<SNAP_SIZE) return 0;
    snapshot(buf);
    return SNAP_SIZE;
}
void tud_hid_set_report_cb(uint8_t i,uint8_t id,hid_report_type_t type,const uint8_t *buf,uint16_t n) {
    if (!i && type==HID_REPORT_TYPE_FEATURE) lamp_set(id,buf,n);
}
void tud_mount_cb(void) { lamp_reset(); }
void tud_umount_cb(void) { lamp_reset(); }
int main(void) {
    pico_get_unique_board_id_string(serial,sizeof serial);
    lamp_reset();
    tud_init(0);
    while (1) tud_task();
}
