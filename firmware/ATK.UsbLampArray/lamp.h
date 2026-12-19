#pragma once
#include <stdint.h>
void lamp_reset(void);
void lamp_set(uint8_t id,const uint8_t *data,uint16_t len);
uint16_t lamp_get(uint8_t id,uint8_t *data,uint16_t cap);
#define SNAP_SIZE 209
void snapshot(uint8_t *out);
