/* ATK.ChromaBridge -- host-side unit tests for the LampArray wire format.
 *
 * Nothing here touches a driver, a device or a kernel header.  The test
 * compiles the very same driver/AtkLampProtocol.c the driver links, so a
 * passing run says something about the kernel code and not just about the
 * vectors.
 *
 * Three groups:
 *   1. descriptor structure -- walks the item stream the way HID does and
 *      checks the sizes, the report IDs, the collections and the hash;
 *   2. report vectors -- every case in tests/vectors.json, including truncated,
 *      out-of-range and unknown-report-id cases;
 *   3. geometry -- the 63/126 lamp tables agree with protocol.rs's constants.
 *
 * Build and run:  tools\run_tests.ps1     (or see the top of that script)
 */

#include <cstdio>
#include <cstring>
#include <cstdlib>

#include "AtkLampProtocol.h"
#include "AtkLampArrayReportDescriptor.h"
#include "vectors.h"

namespace {

int g_failures = 0;
int g_checks = 0;

void check(bool condition, const char* what, const char* file, int line)
{
    g_checks++;
    if (!condition) {
        g_failures++;
        std::printf("FAIL %s:%d  %s\n", file, line, what);
    }
}

#define CHECK(cond) check((cond), #cond, __FILE__, __LINE__)

void check_eq_u(unsigned long expected, unsigned long actual, const char* what,
                const char* file, int line)
{
    g_checks++;
    if (expected != actual) {
        g_failures++;
        std::printf("FAIL %s:%d  %s: expected %lu, got %lu\n", file, line, what,
                    expected, actual);
    }
}

#define CHECK_EQ(expected, actual) \
    check_eq_u((unsigned long)(expected), (unsigned long)(actual), #actual, __FILE__, __LINE__)

// ---------------------------------------------------------------------------
// 1. Descriptor
// ---------------------------------------------------------------------------

struct Item {
    int size;      // 0, 1, 2 or 4 data bytes
    int type;      // 0 main, 1 global, 2 local
    int tag;
    unsigned int data;
};

bool walk_descriptor(const unsigned char* bytes, unsigned length, Item* items, unsigned capacity,
                     unsigned* count)
{
    unsigned index = 0;
    unsigned produced = 0;
    while (index < length) {
        unsigned char prefix = bytes[index++];
        int size = prefix & 0x03;
        if (size == 3) {
            size = 4;
        }
        int type = (prefix >> 2) & 0x03;
        int tag = prefix >> 4;
        if (type == 3) {
            return false;  // reserved item type
        }
        if (index + (unsigned)size > length) {
            return false;  // an item claims more bytes than the array holds
        }
        unsigned int data = 0;
        for (int offset = 0; offset < size; offset++) {
            data |= (unsigned int)bytes[index + offset] << (8 * offset);
        }
        index += (unsigned)size;
        if (produced < capacity) {
            items[produced].size = size;
            items[produced].type = type;
            items[produced].tag = tag;
            items[produced].data = data;
        }
        produced++;
    }
    *count = produced;
    return index == length;
}

unsigned long long fnv1a64(const unsigned char* bytes, unsigned length)
{
    unsigned long long value = 0xCBF29CE484222325ULL;
    for (unsigned index = 0; index < length; index++) {
        value ^= (unsigned long long)bytes[index];
        value *= 0x100000001B3ULL;
    }
    return value;
}

// Bit counts the descriptor declares for one report ID.
struct ReportShape {
    unsigned id;
    unsigned long long featureBits;
    unsigned long long outputBits;
    unsigned long long inputBits;
    unsigned long long collectionDepth;
};

void analyse_descriptor(const unsigned char* bytes, unsigned length, ReportShape* shapes,
                        unsigned shapeCount, unsigned* reportIds, unsigned* reportIdCount)
{
    static const unsigned kMaxItems = 512;
    Item items[kMaxItems];
    unsigned count = 0;
    bool ok = walk_descriptor(bytes, length, items, kMaxItems, &count);
    CHECK(ok);
    CHECK(count <= kMaxItems);

    unsigned currentId = 0;
    unsigned long long reportSize = 0;
    unsigned long long reportCount = 0;
    int depth = 0;

    for (unsigned index = 0; index < count; index++) {
        const Item& item = items[index];
        if (item.type == 1) {  // global
            if (item.tag == 0x7) {
                reportSize = item.data;
            } else if (item.tag == 0x9) {
                reportCount = item.data;
            } else if (item.tag == 0x8) {
                currentId = item.data;
                bool seen = false;
                for (unsigned slot = 0; slot < shapeCount; slot++) {
                    if (shapes[slot].id == currentId) {
                        seen = true;
                    }
                }
                if (!seen) {
                    for (unsigned slot = 0; slot < shapeCount; slot++) {
                        if (shapes[slot].id == 0) {
                            shapes[slot].id = currentId;
                            break;
                        }
                    }
                }
                if (reportIds != 0 && *reportIdCount < 16) {
                    bool duplicate = false;
                    for (unsigned slot = 0; slot < *reportIdCount; slot++) {
                        if (reportIds[slot] == currentId) {
                            duplicate = true;
                        }
                    }
                    if (!duplicate) {
                        reportIds[(*reportIdCount)++] = currentId;
                    }
                }
            }
        } else if (item.type == 0) {  // main
            if (item.tag == 0xA) {
                depth++;
            } else if (item.tag == 0xC) {
                depth--;
                CHECK(depth >= 0);
            } else if (item.tag == 0x9 || item.tag == 0xB || item.tag == 0x8) {
                unsigned long long bits = reportSize * reportCount;
                for (unsigned slot = 0; slot < shapeCount; slot++) {
                    if (shapes[slot].id == currentId) {
                        if (item.tag == 0x9) {
                            shapes[slot].outputBits += bits;
                        } else if (item.tag == 0xB) {
                            shapes[slot].featureBits += bits;
                        } else {
                            shapes[slot].inputBits += bits;
                        }
                    }
                }
            }
        }
    }
    CHECK(depth == 0);
}

unsigned long long shape_bits(const ReportShape* shapes, unsigned count, unsigned id, int kind)
{
    for (unsigned slot = 0; slot < count; slot++) {
        if (shapes[slot].id == id) {
            if (kind == 0) {
                return shapes[slot].featureBits;
            }
            if (kind == 1) {
                return shapes[slot].outputBits;
            }
            return shapes[slot].inputBits;
        }
    }
    return 0;
}

void test_descriptor_array(const unsigned char* bytes, unsigned length, unsigned long long hash,
                           unsigned attributesPayloadBytes)
{
    std::printf("-- descriptor: %u bytes, %u payload bytes for report 1\n", length,
                attributesPayloadBytes);

    CHECK(length > 0);
    CHECK_EQ(hash, fnv1a64(bytes, length));

    // The three bytes that make Windows see a LampArray at all.
    CHECK_EQ(ATK_HID_USAGE_PAGE_LIGHTING, bytes[1]);
    CHECK_EQ(ATK_HID_USAGE_LAMP_ARRAY, bytes[3]);
    CHECK_EQ(0xA1, bytes[4]);
    CHECK_EQ(0x01, bytes[5]);

    ReportShape shapes[8];
    for (unsigned slot = 0; slot < 8; slot++) {
        shapes[slot].id = 0;
        shapes[slot].featureBits = 0;
        shapes[slot].outputBits = 0;
        shapes[slot].inputBits = 0;
        shapes[slot].collectionDepth = 0;
    }
    unsigned reportIds[16];
    unsigned reportIdCount = 0;
    analyse_descriptor(bytes, length, shapes, 8, reportIds, &reportIdCount);

    // Every report ID from protocol.rs (1..6) plus the auxiliary vendor output (7) appears once.
    CHECK_EQ(7, reportIdCount);
    for (unsigned index = 0; index < reportIdCount; index++) {
        unsigned id = reportIds[index];
        CHECK(id >= ATK_REPORT_ID_ATTRIBUTES && id <= 7u);
        unsigned occurrences = 0;
        for (unsigned scan = 0; scan < reportIdCount; scan++) {
            if (reportIds[scan] == id) {
                occurrences++;
            }
        }
        CHECK_EQ(1, occurrences);
    }

    // Sizes the encoders write, converted to the payload the descriptor declares.
    CHECK_EQ(attributesPayloadBytes * 8u,
             shape_bits(shapes, 8, ATK_REPORT_ID_ATTRIBUTES, 0));
    CHECK_EQ(ATK_ATTRIBUTES_REQUEST_BYTES * 8u - 8u,
             shape_bits(shapes, 8, ATK_REPORT_ID_ATTRIBUTES_REQUEST, 0));
    CHECK_EQ((ATK_ATTRIBUTES_RESPONSE_BYTES - 1u) * 8u,
             shape_bits(shapes, 8, ATK_REPORT_ID_ATTRIBUTES_RESPONSE, 0));
    CHECK_EQ((ATK_MULTI_UPDATE_REPORT_BYTES - 1u) * 8u,
             shape_bits(shapes, 8, ATK_REPORT_ID_MULTI_UPDATE, 0));
    CHECK_EQ((ATK_RANGE_UPDATE_REPORT_BYTES - 1u) * 8u,
             shape_bits(shapes, 8, ATK_REPORT_ID_RANGE_UPDATE, 0));
    CHECK_EQ((ATK_CONTROL_REPORT_BYTES - 1u) * 8u,
             shape_bits(shapes, 8, ATK_REPORT_ID_CONTROL, 0));

    // MS reference 8-slot Feature report: 3 + 8 * 2 + 8 * 4 = 51 bytes (400 payload bits).
    CHECK_EQ(51u, ATK_MULTI_UPDATE_REPORT_BYTES);
    CHECK_EQ(400u, shape_bits(shapes, 8, ATK_REPORT_ID_MULTI_UPDATE, 0));

    // Lighting + Vendor auxiliary TLC only: no input reports and no keyboard usage page,
    // which keeps this from enumerating as a keyboard while letting vhf.sys load.
    bool anyInputReport = false;
    bool anyUnexpectedUsagePage = false;
    unsigned usagePages = 0;
    {
        static const unsigned kMaxItems = 512;
        Item items[kMaxItems];
        unsigned count = 0;
        walk_descriptor(bytes, length, items, kMaxItems, &count);
        for (unsigned index = 0; index < count; index++) {
            const Item& item = items[index];
            if (item.type == 1 && item.tag == 0x0) {
                usagePages++;
                if (item.data != ATK_HID_USAGE_PAGE_LIGHTING && item.data != 0xFF00u) {
                    anyUnexpectedUsagePage = true;
                }
            }
            if (item.type == 0 && item.tag == 0x8) {
                anyInputReport = true;
            }
        }
    }
    CHECK_EQ(2u, usagePages);
    CHECK(!anyInputReport);
    CHECK(!anyUnexpectedUsagePage);
}

// ---------------------------------------------------------------------------
// 2. Report vectors
// ---------------------------------------------------------------------------

const char* status_name(int status)
{
    switch (status) {
    case ATK_STATUS_OK: return "OK";
    case ATK_STATUS_ERR_EMPTY: return "Empty";
    case ATK_STATUS_ERR_UNKNOWN_REPORT: return "UnknownReport";
    case ATK_STATUS_ERR_TRUNCATED: return "Truncated";
    case ATK_STATUS_ERR_LAMP_OUT_OF_RANGE: return "LampOutOfRange";
    case ATK_STATUS_ERR_BAD_RANGE: return "BadRange";
    case ATK_STATUS_ERR_TOO_MANY_LAMPS: return "TooManyLamps";
    default: return "InvalidArgument";
    }
}

void run_update_case(const ATK_TEST_CASE& test)
{
    ATK_REPORT_DECODED decoded;
    unsigned char buffer[256];
    if (test.ReportLen > sizeof(buffer)) {
        CHECK(false);
        return;
    }
    std::memcpy(buffer, test.Report, test.ReportLen);

    int status = AtkDecodeOutputReport(buffer, test.ReportLen, 0, 1, test.LampCount,
                                       test.Layout, &decoded);
    std::printf("   %-40s -> %s\n", test.Name, status_name(status));

    CHECK_EQ(test.ExpectOk ? ATK_STATUS_OK : test.Error, status);
    if (status != ATK_STATUS_OK) {
        CHECK_EQ(test.Needed, decoded.Needed);
        CHECK_EQ(test.Got, decoded.Got);
        if (status == ATK_STATUS_ERR_LAMP_OUT_OF_RANGE) {
            CHECK_EQ(test.BadLamp, decoded.BadLamp);
        }
        if (status == ATK_STATUS_ERR_BAD_RANGE) {
            CHECK_EQ(test.BadStart, decoded.BadStart);
            CHECK_EQ(test.BadEnd, decoded.BadEnd);
        }
        if (status == ATK_STATUS_ERR_TOO_MANY_LAMPS) {
            CHECK_EQ(test.BadCount, decoded.BadCount);
        }
        if (status == ATK_STATUS_ERR_UNKNOWN_REPORT) {
            CHECK_EQ(test.Register, decoded.Register);
        }
        return;
    }

    CHECK_EQ(test.Complete, decoded.Complete);
    CHECK_EQ(test.LampLen, decoded.LampCount);
    for (unsigned index = 0; index < test.LampLen && index < decoded.LampCount; index++) {
        CHECK_EQ(test.Lamps[index].LampId, decoded.Lamps[index].LampId);
        CHECK_EQ(test.Lamps[index].Red, decoded.Lamps[index].Red);
        CHECK_EQ(test.Lamps[index].Green, decoded.Lamps[index].Green);
        CHECK_EQ(test.Lamps[index].Blue, decoded.Lamps[index].Blue);
        CHECK_EQ(test.Lamps[index].Intensity, decoded.Lamps[index].Intensity);
    }
}

void run_control_case(const ATK_TEST_CASE& test)
{
    ATK_REPORT_DECODED decoded;
    unsigned char buffer[8];
    std::memcpy(buffer, test.Report, test.ReportLen);

    int status = AtkDecodeOutputReport(buffer, test.ReportLen, ATK_REPORT_ID_CONTROL, 1,
                                       test.LampCount, ATK_LAYOUT_GROUPED, &decoded);
    std::printf("   %-40s -> %s\n", test.Name, status_name(status));

    CHECK_EQ(test.ExpectOk ? ATK_STATUS_OK : test.Error, status);
    if (status == ATK_STATUS_OK) {
        CHECK_EQ(test.Autonomous, decoded.Autonomous);
        CHECK_EQ(0u, decoded.LampCount);
    } else {
        CHECK_EQ(test.Needed, decoded.Needed);
        CHECK_EQ(test.Got, decoded.Got);
    }
}

void test_vectors()
{
    std::printf("-- %u report vectors\n", (unsigned)ATK_TEST_CASE_COUNT);
    for (unsigned index = 0; index < ATK_TEST_CASE_COUNT; index++) {
        const ATK_TEST_CASE& test = AtkTestCases[index];
        if (test.Kind == ATK_TEST_KIND_CONTROL) {
            run_control_case(test);
        } else {
            run_update_case(test);
        }
    }

    // A report with no report ID in front of the fields must decode identically
    // when the transport supplies the ID out of band.
    {
        ATK_LAMP_VALUE lamps[2];
        unsigned char report[ATK_MULTI_UPDATE_REPORT_BYTES];
        lamps[0].LampId = 3;
        lamps[0].Red = 1;
        lamps[0].Green = 2;
        lamps[0].Blue = 3;
        lamps[0].Intensity = 200;
        lamps[1] = lamps[0];
        lamps[1].LampId = 4;
        unsigned length = AtkBuildMultiUpdateReport(report, sizeof(report), lamps, 2, 1);
        CHECK_EQ(ATK_MULTI_UPDATE_REPORT_BYTES, length);

        ATK_REPORT_DECODED prefixed;
        ATK_REPORT_DECODED bare;
        CHECK_EQ(ATK_STATUS_OK,
                 AtkDecodeOutputReport(report, length, 0, 1, 63, ATK_LAYOUT_GROUPED, &prefixed));
        CHECK_EQ(ATK_STATUS_OK,
                 AtkDecodeOutputReport(report + 1, length - 1, ATK_REPORT_ID_MULTI_UPDATE, 0, 63,
                                       ATK_LAYOUT_GROUPED, &bare));
        CHECK_EQ(prefixed.LampCount, bare.LampCount);
        CHECK_EQ(prefixed.Complete, bare.Complete);
        for (unsigned index = 0; index < prefixed.LampCount; index++) {
            CHECK_EQ(prefixed.Lamps[index].LampId, bare.Lamps[index].LampId);
            CHECK_EQ(prefixed.Lamps[index].Red, bare.Lamps[index].Red);
        }
    }

    // A truncated buffer must never be read past its end: run the decoder over
    // every prefix length of a full report and require an error for all of them
    // except the declared size.
    {
        ATK_LAMP_VALUE lamps[4];
        unsigned char report[64];
        for (unsigned index = 0; index < 4; index++) {
            lamps[index].LampId = (unsigned short)index;
            lamps[index].Red = (unsigned char)(10 + index);
            lamps[index].Green = 20;
            lamps[index].Blue = 30;
            lamps[index].Intensity = 255;
        }
        unsigned length = AtkBuildMultiUpdateReport(report, sizeof(report), lamps, 4, 1);
        for (unsigned cut = 0; cut < length; cut++) {
            ATK_REPORT_DECODED decoded;
            int status = AtkDecodeOutputReport(report, cut, 0, 1, 63, ATK_LAYOUT_GROUPED,
                                              &decoded);
            if (cut == 0) {
                // nothing at all: report.rs's ReportError::Empty
                CHECK_EQ(ATK_STATUS_ERR_EMPTY, status);
                continue;
            }
            CHECK_EQ(ATK_STATUS_ERR_TRUNCATED, status);
            CHECK_EQ(cut, decoded.Got);
            if (cut < 3) {
                // the flags/count header is not complete, so the count -- and
                // therefore the report size -- is not knowable yet
                CHECK_EQ(3u, decoded.Needed);
            } else {
                CHECK_EQ(length, decoded.Needed);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 3. Geometry and feature reports
// ---------------------------------------------------------------------------

void test_geometry()
{
    std::printf("-- geometry tables\n");
    const unsigned short counts[2] = { ATK_LAMP_COUNT_63, ATK_LAMP_COUNT_126 };
    for (unsigned slot = 0; slot < 2; slot++) {
        unsigned short count = counts[slot];
        const ATK_LAMP_GEOMETRY* table = AtkLampTable(count);
        CHECK(table != 0);
        if (table == 0) {
            continue;
        }
        for (unsigned index = 0; index < count; index++) {
            CHECK_EQ(index, table[index].LampId);
            CHECK(table[index].Purposes != 0);
            CHECK(table[index].X >= 0 && table[index].X <= ATK_LAMP_ARRAY_BOUNDING_WIDTH_UM);
            CHECK(table[index].Y >= 0 && table[index].Y <= ATK_LAMP_ARRAY_BOUNDING_HEIGHT_UM);
        }
        CHECK(AtkLampGeometry(count, count) == 0);
        CHECK(AtkLampGeometry(count, 0) != 0);
    }

    CHECK(AtkLampTable(64) == 0);
    CHECK_EQ(0, AtkNormaliseLampCount(64));
    CHECK_EQ(ATK_LAMP_COUNT_63, AtkNormaliseLampCount(63));
    CHECK_EQ(ATK_LAMP_COUNT_126, AtkNormaliseLampCount(126));

    // lamp 0 of the 126-lamp table is the upper LED of key 0: same X, higher.
    const ATK_LAMP_GEOMETRY* key0 = AtkLampGeometry(ATK_LAMP_COUNT_63, 0);
    const ATK_LAMP_GEOMETRY* upper = AtkLampGeometry(ATK_LAMP_COUNT_126, 0);
    const ATK_LAMP_GEOMETRY* lower = AtkLampGeometry(ATK_LAMP_COUNT_126, 1);
    CHECK(key0 != 0 && upper != 0 && lower != 0);
    if (key0 != 0 && upper != 0 && lower != 0) {
        CHECK_EQ(key0->X, upper->X);
        CHECK_EQ(key0->X, lower->X);
        CHECK(upper->Y < lower->Y);
        CHECK_EQ(key0->Y, upper->Y + 2000);
    }
}

void test_feature_reports()
{
    std::printf("-- feature reports\n");

    ATK_ARRAY_ATTRIBUTES attributes;
    attributes.LampCount = ATK_LAMP_COUNT_126;
    attributes.WidthUm = 315000;
    attributes.HeightUm = 130000;
    attributes.DepthUm = 20000;
    attributes.Kind = ATK_LAMP_ARRAY_KIND_KEYBOARD;
    attributes.MinUpdateIntervalUs = 33333;

    unsigned char buffer[32];
    unsigned length = AtkBuildAttributesReport(buffer, sizeof(buffer), &attributes, 0);
    CHECK_EQ(ATK_ATTRIBUTES_REPORT_BYTES, length);
    CHECK_EQ(ATK_REPORT_ID_ATTRIBUTES, buffer[0]);
    CHECK_EQ(126, buffer[1] | (buffer[2] << 8));
    CHECK_EQ(315000, (unsigned)(buffer[3] | (buffer[4] << 8) | (buffer[5] << 16)
                                | ((unsigned)buffer[6] << 24)));
    CHECK_EQ(ATK_LAMP_ARRAY_KIND_KEYBOARD, (unsigned)(buffer[15] | (buffer[16] << 8)
                                                      | (buffer[17] << 16) | ((unsigned)buffer[18] << 24)));
    CHECK_EQ(33333, (unsigned)(buffer[19] | (buffer[20] << 8)));

    unsigned padded = AtkBuildAttributesReport(buffer, sizeof(buffer), &attributes, 1);
    CHECK_EQ(ATK_ATTRIBUTES_REPORT_BYTES + 1u, padded);
    CHECK_EQ(0u, buffer[23]);

    // Too small a buffer is refused, not overrun.
    unsigned char tiny[4];
    CHECK_EQ(0u, AtkBuildAttributesReport(tiny, sizeof(tiny), &attributes, 0));

    const ATK_LAMP_GEOMETRY* lamp = AtkLampGeometry(ATK_LAMP_COUNT_63, 62);
    CHECK(lamp != 0);
    if (lamp != 0) {
        unsigned response = AtkBuildAttributesResponse(buffer, sizeof(buffer), 62, lamp, 4000);
        CHECK_EQ(ATK_ATTRIBUTES_RESPONSE_BYTES, response);
        CHECK_EQ(ATK_REPORT_ID_ATTRIBUTES_RESPONSE, buffer[0]);
        CHECK_EQ(62, buffer[1] | (buffer[2] << 8));
        CHECK_EQ((unsigned)(lamp->X & 0xFF), (unsigned)buffer[3]);
        CHECK_EQ(4000, (unsigned)(buffer[15] | (buffer[16] << 8)));
        CHECK_EQ(255u, (unsigned)buffer[23]);
        // HUTRR84 3.2.5: 255/255/255 channels + IntensityLevelCount 1 = the RGB
        // lamp with 16,777,216 colours (no separate overall-brightness levels).
        CHECK_EQ(1u, (unsigned)buffer[26]);
        CHECK_EQ(1u, (unsigned)buffer[27]);
        CHECK_EQ((unsigned)(lamp->InputBinding & 0xFFu), (unsigned)buffer[28]);
    }

    // LampAttributesRequest: report ID 2 plus a 16-bit lamp id.
    {
        unsigned char request[3];
        request[0] = ATK_REPORT_ID_ATTRIBUTES_REQUEST;
        request[1] = 62;
        request[2] = 0;
        unsigned short lampId = 0xFFFF;
        CHECK_EQ(ATK_STATUS_OK, AtkDecodeAttributesRequest(request, 3, 1, 63, &lampId));
        CHECK_EQ(62, lampId);
        CHECK_EQ(ATK_STATUS_ERR_TRUNCATED, AtkDecodeAttributesRequest(request, 2, 1, 63, &lampId));
        request[1] = 63;
        CHECK_EQ(ATK_STATUS_ERR_LAMP_OUT_OF_RANGE,
                 AtkDecodeAttributesRequest(request, 3, 1, 63, &lampId));
        request[0] = ATK_REPORT_ID_CONTROL;
        CHECK_EQ(ATK_STATUS_ERR_UNKNOWN_REPORT,
                 AtkDecodeAttributesRequest(request, 3, 1, 63, &lampId));
    }

    // The control report encoder round-trips through the decoder.
    {
        unsigned char control[ATK_CONTROL_REPORT_BYTES];
        CHECK_EQ(ATK_CONTROL_REPORT_BYTES, AtkBuildControlReport(control, sizeof(control), 1));
        ATK_REPORT_DECODED decoded;
        CHECK_EQ(ATK_STATUS_OK, AtkDecodeOutputReport(control, ATK_CONTROL_REPORT_BYTES, 0, 1, 63,
                                                      ATK_LAYOUT_GROUPED, &decoded));
        CHECK_EQ(1, decoded.Autonomous);
    }
}

}  // namespace

int main()
{
    std::printf("ATK.VirtualLampArray wire-format tests\n\n");

    test_descriptor_array(AtkLampArrayReportDescriptorPad,
                          ATK_LAMPARRAY_REPORT_DESCRIPTOR_PAD_LENGTH,
                          ATK_DESCRIPTOR_PAD_FNV1A64, 23);
    std::printf("\n");
    test_descriptor_array(AtkLampArrayReportDescriptorNoPad,
                          ATK_LAMPARRAY_REPORT_DESCRIPTOR_NOPAD_LENGTH,
                          ATK_DESCRIPTOR_NOPAD_FNV1A64, 22);
    std::printf("\n");
    test_vectors();
    std::printf("\n");
    test_geometry();
    std::printf("\n");
    test_feature_reports();

    std::printf("\n%d checks, %d failure(s)\n", g_checks, g_failures);
    return g_failures == 0 ? 0 : 1;
}
