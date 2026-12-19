#include <assert.h>
#include <io.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include "lamp.h"
#include "AtkLampProtocol.h"

int main(void) {
    uint8_t b[64],s[SNAP_SIZE],off=0,on=1;
    _setmode(_fileno(stdout),_O_BINARY);
    lamp_reset();
    assert(lamp_get(1,b,64)==22 && b[0]==63);
    for(int i=0;i<63;i++)
        assert(lamp_get(3,b,64)==28 && b[0]==i && b[25]==1);
    uint8_t request[]={62,0};
    lamp_set(2,request,2);
    assert(lamp_get(3,b,64)==28 && b[0]==62);
    assert(lamp_get(3,b,64)==28 && b[0]==0);
    lamp_set(6,&off,1);
    for(int i=0;i<63;i+=8) {
        memset(b,0,50);
        b[0]=i==56?7:8;
        b[1]=i==56;
        for(int j=0;j<b[0];j++) {
            b[2+2*j]=i+j;
            b[18+4*j]=i+j;
            b[20+4*j]=49;
            b[21+4*j]=j%2?255:1;
        }
        lamp_set(4,b,50);
        snapshot(s);
        assert(s[5]==b[1] && s[8]==b[1]);
        if (!b[1]) assert(s[22]==0);
    }
    assert(!s[6] && s[12]==8 && !s[16]);
    for(int i=0;i<63;i++) assert(s[20+3*i]==i && s[22+3*i]==49);
    assert(fwrite(s,1,sizeof s,stdout)==sizeof s);
    uint8_t range[]={1,0,0,62,0,24,0,49,0};
    lamp_set(5,range,9);
    snapshot(s);
    for(int i=20;i<SNAP_SIZE;i++) assert(s[i]==0);
    range[8]=1;
    lamp_set(5,range,9);
    snapshot(s);
    assert(s[8]==3 && s[20]==24 && s[208]==49);
    range[3]=63;
    lamp_set(5,range,9);
    snapshot(s);
    assert(!s[5] && s[16]==1 && s[8]==3);
    lamp_set(6,&on,1);
    snapshot(s);
    assert(!s[5] && s[6]);
    return 0;
}

