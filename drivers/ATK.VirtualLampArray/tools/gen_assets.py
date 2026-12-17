#!/usr/bin/env python3
"""Generate the C tables that must agree, byte for byte, with native/crates/lamparray.

This is a *transcription*, not an independent implementation: every number below
is read out of the Rust crate, and the item list is written in the same order as
``DescriptorBuilder::items()``.  The point of generating instead of hand-typing is
that 200 descriptor bytes and 189 lamp coordinates are not something a human
should retype; the point of keeping it in the repo is that a reviewer can diff
this file against ``descriptor.rs`` and ``topology.rs`` and see the correspondence.

Outputs
-------
descriptor/AtkLampArrayReportDescriptor.h   report descriptor byte arrays
driver/AtkLampTopologyTable.h               63- and 126-lamp geometry tables
tests/vectors.json                          report test vectors for both sides

Run:  python3 tools/gen_assets.py
"""

import hashlib
import json
import os
import struct

HERE = os.path.dirname(os.path.abspath(__file__))
BASE = os.path.dirname(HERE)

# ---------------------------------------------------------------------------
# Constants copied from lib.rs / protocol.rs
# ---------------------------------------------------------------------------

USAGE_PAGE_LIGHTING = 0x59

U = {
    "LAMP_ARRAY": 0x01,
    "LAMP_ARRAY_ATTRIBUTES_REPORT": 0x02,
    "LAMP_COUNT": 0x03,
    "BOUNDING_BOX_WIDTH": 0x04,
    "BOUNDING_BOX_HEIGHT": 0x05,
    "BOUNDING_BOX_DEPTH": 0x06,
    "LAMP_ARRAY_KIND": 0x07,
    "MIN_UPDATE_INTERVAL": 0x08,
    "LAMP_ATTRIBUTES_REQUEST_REPORT": 0x20,
    "LAMP_ID": 0x21,
    "LAMP_ATTRIBUTES_RESPONSE_REPORT": 0x22,
    "POSITION_X": 0x23,
    "POSITION_Y": 0x24,
    "POSITION_Z": 0x25,
    "LAMP_PURPOSES": 0x26,
    "UPDATE_LATENCY": 0x27,
    "RED_LEVEL_COUNT": 0x28,
    "GREEN_LEVEL_COUNT": 0x29,
    "BLUE_LEVEL_COUNT": 0x2A,
    "INTENSITY_LEVEL_COUNT": 0x2B,
    "IS_PROGRAMMABLE": 0x2C,
    "LAMP_MULTI_UPDATE_REPORT": 0x50,
    "RED_UPDATE_CHANNEL": 0x51,
    "GREEN_UPDATE_CHANNEL": 0x52,
    "BLUE_UPDATE_CHANNEL": 0x53,
    "INTENSITY_UPDATE_CHANNEL": 0x54,
    "LAMP_UPDATE_FLAGS": 0x55,
    "LAMP_RANGE_UPDATE_REPORT": 0x60,
    "LAMP_ID_START": 0x61,
    "LAMP_ID_END": 0x62,
    "LAMP_ARRAY_CONTROL_REPORT": 0x70,
    "AUTONOMOUS_MODE": 0x71,
    "INPUT_BINDING": 0x2D,
}

RID = {
    "ATTRIBUTES": 0x01,
    "ATTRIBUTES_REQUEST": 0x02,
    "ATTRIBUTES_RESPONSE": 0x03,
    "MULTI_UPDATE": 0x04,
    "RANGE_UPDATE": 0x05,
    "CONTROL": 0x06,
}

MULTI_UPDATE_SLOTS = 8
LAMP_ENTRY_BYTES = 6
MULTI_UPDATE_REPORT_BYTES = 1 + 1 + 1 + MULTI_UPDATE_SLOTS * LAMP_ENTRY_BYTES  # 51

PURPOSE_CONTROL = 1 << 0
PURPOSE_ACCENT = 1 << 1
KEY_BACKLIGHT = PURPOSE_CONTROL | PURPOSE_ACCENT

KIND_KEYBOARD = 0x01

# ---------------------------------------------------------------------------
# HID short-item encoder (descriptor.rs::Item::encode)
# ---------------------------------------------------------------------------

MAIN, GLOBAL, LOCAL = "M", "G", "L"
KIND_BITS = {MAIN: 0, GLOBAL: 1, LOCAL: 2}

# tags
T_OUTPUT, T_FEATURE, T_COLLECTION, T_END_COLLECTION = 0x9, 0xB, 0xA, 0xC
T_USAGE_PAGE, T_LOGICAL_MIN, T_LOGICAL_MAX = 0x0, 0x1, 0x2
T_REPORT_SIZE, T_REPORT_ID, T_REPORT_COUNT = 0x7, 0x8, 0x9
T_USAGE = 0x0

COLLECTION_APPLICATION = 0x01
COLLECTION_LOGICAL = 0x02


def enc_item(kind, tag, data):
    """Encode one short item with the smallest data size that holds the value.

    HID LogicalMaximum is signed two's complement, so positive values >= 0x80
    (e.g. 0xFF) need 2 bytes (26 FF 00) and >= 0x8000 (e.g. 0xFFFF) need 4 bytes
    (27 FF FF 00 00) so the parser does not read them as -1.
    """
    is_signed_pos_max = (kind == GLOBAL and tag == T_LOGICAL_MAX)
    if kind == GLOBAL and tag == T_LOGICAL_MIN and data == 0:
        size_code, body = 1, b"\x00"
    elif data == 0:
        size_code, body = 0, b""
    elif data <= (0x7F if is_signed_pos_max else 0xFF):
        size_code, body = 1, struct.pack("<B", data)
    elif data <= (0x7FFF if is_signed_pos_max else 0xFFFF):
        size_code, body = 2, struct.pack("<H", data)
    else:
        size_code, body = 3, struct.pack("<I", data)
    return bytes([(tag << 4) | (KIND_BITS[kind] << 2) | size_code]) + body


def build_items():
    """The item sequence of DescriptorBuilder::items(), with readable labels.

    Each entry is (kind, tag, data, label, is_padding).  ``is_padding`` marks the
    three items that descriptor.rs appends to reach a 20-byte attributes payload;
    see the note in descriptor/README.md.
    """
    it = []

    def g(tag, data, label, pad=False):
        it.append((GLOBAL, tag, data, label, pad))

    def m(tag, data, label, pad=False):
        it.append((MAIN, tag, data, label, pad))

    def u(usage_id):
        it.append((LOCAL, T_USAGE, usage_id, usage_name(usage_id), False))

    g(T_USAGE_PAGE, USAGE_PAGE_LIGHTING, "UsagePage(Lighting 0x59)")
    u(U["LAMP_ARRAY"])
    m(T_COLLECTION, COLLECTION_APPLICATION, "Collection(Application)")

    # --- Feature report 1: array attributes --------------------------------
    g(T_REPORT_ID, RID["ATTRIBUTES"], "ReportId(1) LampArrayAttributes")
    u(U["LAMP_ARRAY_ATTRIBUTES_REPORT"])
    m(T_COLLECTION, COLLECTION_LOGICAL, "Collection(Logical)")
    u(U["LAMP_COUNT"])
    g(T_LOGICAL_MIN, 0, "LogicalMinimum(0)")
    g(T_LOGICAL_MAX, 0xFFFF, "LogicalMaximum(0xFFFF)")
    g(T_REPORT_SIZE, 16, "ReportSize(16)")
    g(T_REPORT_COUNT, 1, "ReportCount(1)")
    m(T_FEATURE, 0x02, "Feature(Data,Var,Abs)")
    for name in ("BOUNDING_BOX_WIDTH", "BOUNDING_BOX_HEIGHT", "BOUNDING_BOX_DEPTH"):
        u(U[name])
        g(T_LOGICAL_MAX, 0x7FFFFFFF, "LogicalMaximum(0x7FFFFFFF)")
        g(T_REPORT_SIZE, 32, "ReportSize(32)")
        g(T_REPORT_COUNT, 1, "ReportCount(1)")
        m(T_FEATURE, 0x02, "Feature(Data,Var,Abs)")
    u(U["LAMP_ARRAY_KIND"])
    g(T_LOGICAL_MAX, 0x7FFFFFFF, "LogicalMaximum(0x7FFFFFFF)")
    g(T_REPORT_SIZE, 32, "ReportSize(32)")
    g(T_REPORT_COUNT, 1, "ReportCount(1)")
    m(T_FEATURE, 0x02, "Feature(Data,Var,Abs)")
    u(U["MIN_UPDATE_INTERVAL"])
    g(T_LOGICAL_MAX, 0x7FFFFFFF, "LogicalMaximum(0x7FFFFFFF)")
    g(T_REPORT_SIZE, 32, "ReportSize(32)")
    g(T_REPORT_COUNT, 1, "ReportCount(1)")
    m(T_FEATURE, 0x02, "Feature(Data,Var,Abs)")
    # descriptor.rs::attributes_padding() == 1
    g(T_REPORT_SIZE, 8, "ReportSize(8) [pad]", pad=True)
    g(T_REPORT_COUNT, 1, "ReportCount(1) [pad]", pad=True)
    m(T_FEATURE, 0x02, "Feature(Data,Var,Abs) [pad]", pad=True)
    m(T_END_COLLECTION, 0, "EndCollection")

    # --- Feature report 2: attributes request ------------------------------
    g(T_REPORT_ID, RID["ATTRIBUTES_REQUEST"], "ReportId(2) LampAttributesRequest")
    u(U["LAMP_ATTRIBUTES_REQUEST_REPORT"])
    m(T_COLLECTION, COLLECTION_LOGICAL, "Collection(Logical)")
    u(U["LAMP_ID"])
    g(T_LOGICAL_MIN, 0, "LogicalMinimum(0)")
    g(T_LOGICAL_MAX, 0xFFFF, "LogicalMaximum(0xFFFF)")
    g(T_REPORT_SIZE, 16, "ReportSize(16)")
    g(T_REPORT_COUNT, 1, "ReportCount(1)")
    m(T_FEATURE, 0x02, "Feature(Data,Var,Abs)")
    m(T_END_COLLECTION, 0, "EndCollection")

    # --- Feature report 3: attributes response -----------------------------
    g(T_REPORT_ID, RID["ATTRIBUTES_RESPONSE"], "ReportId(3) LampAttributesResponse")
    u(U["LAMP_ATTRIBUTES_RESPONSE_REPORT"])
    m(T_COLLECTION, COLLECTION_LOGICAL, "Collection(Logical)")
    u(U["LAMP_ID"])
    g(T_LOGICAL_MIN, 0, "LogicalMinimum(0)")
    g(T_LOGICAL_MAX, 0xFFFF, "LogicalMaximum(0xFFFF)")
    g(T_REPORT_SIZE, 16, "ReportSize(16)")
    g(T_REPORT_COUNT, 1, "ReportCount(1)")
    m(T_FEATURE, 0x02, "Feature(Data,Var,Abs)")
    for name in ("POSITION_X", "POSITION_Y", "POSITION_Z"):
        u(U[name])
        g(T_LOGICAL_MIN, 0, "LogicalMinimum(0)")
        g(T_LOGICAL_MAX, 0x7FFFFFFF, "LogicalMaximum(0x7FFFFFFF)")
        g(T_REPORT_SIZE, 32, "ReportSize(32)")
        g(T_REPORT_COUNT, 1, "ReportCount(1)")
        m(T_FEATURE, 0x02, "Feature(Data,Var,Abs)")
    u(U["UPDATE_LATENCY"])
    g(T_LOGICAL_MIN, 0, "LogicalMinimum(0)")
    g(T_LOGICAL_MAX, 0x7FFFFFFF, "LogicalMaximum(0x7FFFFFFF)")
    g(T_REPORT_SIZE, 32, "ReportSize(32)")
    g(T_REPORT_COUNT, 1, "ReportCount(1)")
    m(T_FEATURE, 0x02, "Feature(Data,Var,Abs)")
    u(U["LAMP_PURPOSES"])
    g(T_LOGICAL_MAX, 0x7FFFFFFF, "LogicalMaximum(0x7FFFFFFF)")
    g(T_REPORT_SIZE, 32, "ReportSize(32)")
    g(T_REPORT_COUNT, 1, "ReportCount(1)")
    m(T_FEATURE, 0x02, "Feature(Data,Var,Abs)")
    for name in ("RED_LEVEL_COUNT", "GREEN_LEVEL_COUNT", "BLUE_LEVEL_COUNT",
                 "INTENSITY_LEVEL_COUNT", "IS_PROGRAMMABLE", "INPUT_BINDING"):
        u(U[name])
        g(T_LOGICAL_MAX, 0xFF, "LogicalMaximum(0xFF)")
        g(T_REPORT_SIZE, 8, "ReportSize(8)")
        g(T_REPORT_COUNT, 1, "ReportCount(1)")
        m(T_FEATURE, 0x02, "Feature(Data,Var,Abs)")
    m(T_END_COLLECTION, 0, "EndCollection")

    # --- Feature report 4: multi update (8 slots, MS reference) ------------
    g(T_REPORT_ID, RID["MULTI_UPDATE"], "ReportId(4) LampMultiUpdate")
    u(U["LAMP_MULTI_UPDATE_REPORT"])
    m(T_COLLECTION, COLLECTION_LOGICAL, "Collection(Logical)")
    u(U["LAMP_COUNT"])
    g(T_LOGICAL_MIN, 0, "LogicalMinimum(0)")
    g(T_LOGICAL_MAX, MULTI_UPDATE_SLOTS, "LogicalMaximum(8)")
    g(T_REPORT_SIZE, 8, "ReportSize(8)")
    g(T_REPORT_COUNT, 1, "ReportCount(1)")
    m(T_FEATURE, 0x02, "Feature(Data,Var,Abs)")
    u(U["LAMP_UPDATE_FLAGS"])
    g(T_LOGICAL_MAX, 1, "LogicalMaximum(1)")
    g(T_REPORT_SIZE, 8, "ReportSize(8)")
    g(T_REPORT_COUNT, 1, "ReportCount(1)")
    m(T_FEATURE, 0x02, "Feature(Data,Var,Abs)")
    u(U["LAMP_ID"])
    g(T_LOGICAL_MAX, 0xFFFF, "LogicalMaximum(0xFFFF)")
    g(T_REPORT_SIZE, 16, "ReportSize(16)")
    g(T_REPORT_COUNT, MULTI_UPDATE_SLOTS, "ReportCount(8)")
    m(T_FEATURE, 0x02, "Feature(Data,Var,Abs)")
    for _ in range(MULTI_UPDATE_SLOTS):
        for name in ("RED_UPDATE_CHANNEL", "GREEN_UPDATE_CHANNEL",
                     "BLUE_UPDATE_CHANNEL", "INTENSITY_UPDATE_CHANNEL"):
            u(U[name])
    g(T_LOGICAL_MAX, 0xFF, "LogicalMaximum(0xFF)")
    g(T_REPORT_SIZE, 8, "ReportSize(8)")
    g(T_REPORT_COUNT, MULTI_UPDATE_SLOTS * 4, "ReportCount(32)")
    m(T_FEATURE, 0x02, "Feature(Data,Var,Abs)")
    m(T_END_COLLECTION, 0, "EndCollection")

    # --- Feature report 5: range update ------------------------------------
    g(T_REPORT_ID, RID["RANGE_UPDATE"], "ReportId(5) LampRangeUpdate")
    u(U["LAMP_RANGE_UPDATE_REPORT"])
    m(T_COLLECTION, COLLECTION_LOGICAL, "Collection(Logical)")
    u(U["LAMP_UPDATE_FLAGS"])
    g(T_LOGICAL_MIN, 0, "LogicalMinimum(0)")
    g(T_LOGICAL_MAX, 1, "LogicalMaximum(1)")
    g(T_REPORT_SIZE, 8, "ReportSize(8)")
    g(T_REPORT_COUNT, 1, "ReportCount(1)")
    m(T_FEATURE, 0x02, "Feature(Data,Var,Abs)")
    for name in ("LAMP_ID_START", "LAMP_ID_END"):
        u(U[name])
        g(T_LOGICAL_MAX, 0xFFFF, "LogicalMaximum(0xFFFF)")
        g(T_REPORT_SIZE, 16, "ReportSize(16)")
        g(T_REPORT_COUNT, 1, "ReportCount(1)")
        m(T_FEATURE, 0x02, "Feature(Data,Var,Abs)")
    for name in ("RED_UPDATE_CHANNEL", "GREEN_UPDATE_CHANNEL",
                 "BLUE_UPDATE_CHANNEL", "INTENSITY_UPDATE_CHANNEL"):
        u(U[name])
        g(T_LOGICAL_MAX, 0xFF, "LogicalMaximum(0xFF)")
        g(T_REPORT_SIZE, 8, "ReportSize(8)")
        g(T_REPORT_COUNT, 1, "ReportCount(1)")
        m(T_FEATURE, 0x02, "Feature(Data,Var,Abs)")
    m(T_END_COLLECTION, 0, "EndCollection")

    # --- Feature report 6: control -----------------------------------------
    g(T_REPORT_ID, RID["CONTROL"], "ReportId(6) LampArrayControl")
    u(U["LAMP_ARRAY_CONTROL_REPORT"])
    m(T_COLLECTION, COLLECTION_LOGICAL, "Collection(Logical)")
    u(U["AUTONOMOUS_MODE"])
    g(T_LOGICAL_MIN, 0, "LogicalMinimum(0)")
    g(T_LOGICAL_MAX, 1, "LogicalMaximum(1)")
    g(T_REPORT_SIZE, 8, "ReportSize(8)")
    g(T_REPORT_COUNT, 1, "ReportCount(1)")
    m(T_FEATURE, 0x02, "Feature(Data,Var,Abs)")
    m(T_END_COLLECTION, 0, "EndCollection")

    m(T_END_COLLECTION, 0, "EndCollection (application)")

    # --- Separate Vendor TLC for VHF Output requirement --------------------
    g(T_USAGE_PAGE, 0xFF00, "UsagePage(Vendor 0xFF00)")
    u(0x01)
    m(T_COLLECTION, COLLECTION_APPLICATION, "Collection(Application)")
    g(T_REPORT_ID, 0x07, "ReportId(7) Vendor")
    u(0x01)
    g(T_LOGICAL_MIN, 0, "LogicalMinimum(0)")
    g(T_LOGICAL_MAX, 0xFF, "LogicalMaximum(0xFF)")
    g(T_REPORT_SIZE, 8, "ReportSize(8)")
    g(T_REPORT_COUNT, 1, "ReportCount(1)")
    m(T_OUTPUT, 0x02, "Output(Data,Var,Abs)")
    m(T_END_COLLECTION, 0, "EndCollection (vendor)")
    return it


def usage_name(usage_id):
    for name, value in U.items():
        if value == usage_id:
            return "Usage(%s 0x%02X)" % (name, usage_id)
    return "Usage(0x%02X)" % usage_id


def emit_descriptor(items, drop_pad):
    out = bytearray()
    lines = []
    for (kind, tag, data, label, is_pad) in items:
        if drop_pad and is_pad:
            continue
        raw = enc_item(kind, tag, data)
        out.extend(raw)
        lines.append("    /* %-58s */ %s," % (label, ", ".join("0x%02X" % b for b in raw)))
    return bytes(out), lines


# ---------------------------------------------------------------------------
# Topology (topology.rs)
# ---------------------------------------------------------------------------

ROW_WIDTHS = [14, 14, 13, 13, 9]
BOARD_WIDTH_UM = 315_000
BOARD_HEIGHT_UM = 130_000
BOARD_DEPTH_UM = 20_000
MIN_UPDATE_INTERVAL_US = 33_333
LED_SEPARATION_UM = 4_000

ROWS = [
    ["Esc", "1", "2", "3", "4", "5", "6", "7", "8", "9", "0", "-", "=", "Backspace"],
    ["Tab", "q", "w", "e", "r", "t", "y", "u", "i", "o", "p", "[", "]", "\\"],
    ["Caps", "a", "s", "d", "f", "g", "h", "j", "k", "l", ";", "'", "Enter"],
    ["Shift", "z", "x", "c", "v", "b", "n", "m", ",", ".", "/", "Shift", "Up"],
    ["Ctrl", "Win", "Alt", "Space", "Alt", "Fn", "Left", "Down", "Right"],
]


def keyboard_usage(label):
    if len(label) == 1:
        ch = label
        if "a" <= ch <= "z":
            return 0x04 + (ord(ch) - ord("a"))
        if "0" <= ch <= "9":
            digit = ord(ch) - ord("0")
            return 0x27 if digit == 0 else 0x1E + (digit - 1)
        if ch == " ":
            return 0x2C
    return {
        "Esc": 0x29, "Tab": 0x2B, "Caps": 0x39, "Enter": 0x28, "Backspace": 0x2A,
        "Shift": 0xE1, "Ctrl": 0xE0, "Win": 0xE3, "Alt": 0xE2,
    }.get(label, 0)


def keyboard_63():
    lamps = []
    lamp_id = 0
    y = 0
    row_height = BOARD_HEIGHT_UM // len(ROW_WIDTHS)
    for row, width in enumerate(ROW_WIDTHS):
        key_width = BOARD_WIDTH_UM // width
        for col in range(width):
            label = ROWS[row][col] if col < len(ROWS[row]) else "?"
            lamps.append({
                "id": lamp_id,
                "x": key_width * col + key_width // 2,
                "y": y + row_height // 2,
                "z": 0,
                "purposes": KEY_BACKLIGHT,
                "input_binding": keyboard_usage(label),
                "key_index": lamp_id,
                "upper": True,
                "label": label,
            })
            lamp_id += 1
        y += row_height
    assert len(lamps) == 63, len(lamps)
    return lamps


def dual_led_126(keys):
    lamps = []
    for key in keys:
        for upper in (True, False):
            offset = -(LED_SEPARATION_UM // 2) if upper else LED_SEPARATION_UM // 2
            lamps.append({
                "id": len(lamps),
                "x": key["x"],
                "y": key["y"] + offset,
                "z": 0,
                "purposes": KEY_BACKLIGHT,
                "input_binding": key["input_binding"],
                "key_index": key["key_index"],
                "upper": upper,
                "label": key["label"],
            })
    assert len(lamps) == 126, len(lamps)
    return lamps


def validate(lamps, width, height, expected):
    problems = []
    if len(lamps) != expected:
        problems.append("%d lamps, expected %d" % (len(lamps), expected))
    for index, lamp in enumerate(lamps):
        if lamp["id"] != index:
            problems.append("lamp %d carries id %d" % (index, lamp["id"]))
        if not (0 <= lamp["x"] <= width):
            problems.append("lamp %d x=%d outside" % (index, lamp["x"]))
        if not (0 <= lamp["y"] <= height):
            problems.append("lamp %d y=%d outside" % (index, lamp["y"]))
        if lamp["purposes"] == 0:
            problems.append("lamp %d has no purposes" % index)
    return problems


# ---------------------------------------------------------------------------
# Writers
# ---------------------------------------------------------------------------

BANNER = """/* AUTOGENERATED by tools/gen_assets.py -- do not edit by hand.
 *
 * Source of truth: native/crates/lamparray/src/{descriptor,topology}.rs
 * Regenerate with:  python3 tools/gen_assets.py
 */
"""


def write_descriptor_header(path, rust_bytes, rust_lines, nopad_bytes, nopad_lines):
    with open(path, "w", encoding="ascii", newline="\n") as handle:
        handle.write(BANNER)
        handle.write("""
#ifndef ATK_LAMPARRAY_REPORT_DESCRIPTOR_H
#define ATK_LAMPARRAY_REPORT_DESCRIPTOR_H

/* Variant 0 reproduces descriptor.rs byte for byte, including the one padding
 * byte its attributes_padding() adds.  Variant 1 drops that byte, which is what
 * the LampArray usage tables and protocol.rs's 20-byte report both imply.
 * ATK_LAMPARRAY_DESCRIPTOR_VARIANT selects one at compile time; see
 * descriptor/README.md for the arithmetic behind the difference. */

#define ATK_LAMPARRAY_DESCRIPTOR_VARIANT_PAD   0
#define ATK_LAMPARRAY_DESCRIPTOR_VARIANT_NOPAD 1

#ifndef ATK_LAMPARRAY_DESCRIPTOR_VARIANT
#define ATK_LAMPARRAY_DESCRIPTOR_VARIANT ATK_LAMPARRAY_DESCRIPTOR_VARIANT_PAD
#endif

/* %d bytes -- descriptor.rs as written. */
#define ATK_LAMPARRAY_REPORT_DESCRIPTOR_PAD_LENGTH 0x%04X
static const unsigned char AtkLampArrayReportDescriptorPad[ATK_LAMPARRAY_REPORT_DESCRIPTOR_PAD_LENGTH] = {
%s
};

/* %d bytes -- the same descriptor without the trailing attributes pad item. */
#define ATK_LAMPARRAY_REPORT_DESCRIPTOR_NOPAD_LENGTH 0x%04X
static const unsigned char AtkLampArrayReportDescriptorNoPad[ATK_LAMPARRAY_REPORT_DESCRIPTOR_NOPAD_LENGTH] = {
%s
};

#if ATK_LAMPARRAY_DESCRIPTOR_VARIANT == ATK_LAMPARRAY_DESCRIPTOR_VARIANT_NOPAD
#define ATK_LAMPARRAY_REPORT_DESCRIPTOR            AtkLampArrayReportDescriptorNoPad
#define ATK_LAMPARRAY_REPORT_DESCRIPTOR_LENGTH     ATK_LAMPARRAY_REPORT_DESCRIPTOR_NOPAD_LENGTH
#else
#define ATK_LAMPARRAY_REPORT_DESCRIPTOR            AtkLampArrayReportDescriptorPad
#define ATK_LAMPARRAY_REPORT_DESCRIPTOR_LENGTH     ATK_LAMPARRAY_REPORT_DESCRIPTOR_PAD_LENGTH
#endif

#endif /* ATK_LAMPARRAY_REPORT_DESCRIPTOR_H */
""" % (len(rust_bytes), len(rust_bytes), "\n".join(rust_lines),
       len(nopad_bytes), len(nopad_bytes), "\n".join(nopad_lines)))


def emit_lamp_table(name, lamps):
    lines = ["static const ATK_LAMP_GEOMETRY %s[%d] = {" % (name, len(lamps))]
    for lamp in lamps:
        lines.append("    { %3d, %7d, %7d, %d, 0x%04X, 0x%04X }, /* key %d %-9s %s */" % (
            lamp["id"], lamp["x"], lamp["y"], lamp["z"], lamp["purposes"],
            lamp["input_binding"], lamp["key_index"], lamp["label"],
            "upper" if lamp["upper"] else "lower"))
    lines.append("};")
    return "\n".join(lines)


def write_topology_header(path, keys, dual):
    with open(path, "w", encoding="ascii", newline="\n") as handle:
        handle.write(BANNER)
        handle.write("""
#ifndef ATK_LAMP_TOPOLOGY_TABLE_H
#define ATK_LAMP_TOPOLOGY_TABLE_H

/* Geometry the driver reports through LampAttributesResponse (feature report 3).
 * Units are micrometres, origin at the top-left of the board, X right, Y down,
 * Z toward the user -- the same convention as topology.rs. */

#define ATK_LAMP_MAX                  126
#define ATK_LAMP_COUNT_63              63
#define ATK_LAMP_COUNT_126            126

#define ATK_LAMP_ARRAY_BOUNDING_WIDTH_UM   %d
#define ATK_LAMP_ARRAY_BOUNDING_HEIGHT_UM  %d
#define ATK_LAMP_ARRAY_BOUNDING_DEPTH_UM   %d
#define ATK_LAMP_ARRAY_MIN_UPDATE_INTERVAL_US %d
#define ATK_LAMP_ARRAY_KIND_KEYBOARD       %d

typedef struct _ATK_LAMP_GEOMETRY {
    unsigned short LampId;
    int            X;
    int            Y;
    int            Z;
    unsigned short Purposes;
    unsigned short InputBinding;   /* 0 = no HID usage bound to this lamp */
} ATK_LAMP_GEOMETRY;

%s

%s

#endif /* ATK_LAMP_TOPOLOGY_TABLE_H */
""" % (BOARD_WIDTH_UM, BOARD_HEIGHT_UM, BOARD_DEPTH_UM, MIN_UPDATE_INTERVAL_US,
       KIND_KEYBOARD, emit_lamp_table("AtkLampTable63", keys),
       emit_lamp_table("AtkLampTable126", dual)))


# ---------------------------------------------------------------------------
# Test vectors (protocol.rs semantics)
# ---------------------------------------------------------------------------

def encode_multi(lamps, complete):
    out = bytearray(MULTI_UPDATE_REPORT_BYTES)
    out[0] = RID["MULTI_UPDATE"]
    out[1] = len(lamps)
    out[2] = 1 if complete else 0
    rgbi_base = 3 + MULTI_UPDATE_SLOTS * 2
    for idx, (lamp_id, rgb, intensity) in enumerate(lamps):
        struct.pack_into("<H", out, 3 + idx * 2, lamp_id)
        c = rgbi_base + idx * 4
        out[c:c + 3] = bytes(rgb)
        out[c + 3] = intensity
    return bytes(out)


def encode_range(start, end, rgb, complete, intensity=None):
    out = bytearray([RID["RANGE_UPDATE"], 1 if complete else 0])
    out += struct.pack("<HH", start, end) + bytes(rgb)
    if intensity is not None:
        out.append(intensity)
    return bytes(out)


def decode_update(report, lamp_count, layout="interleaved"):
    """Reference decoder with protocol.rs semantics; used only to fill expectations."""
    if not report:
        return {"ok": False, "error": "Empty"}
    rid = report[0]
    if rid == RID["MULTI_UPDATE"]:
        if len(report) < 3:
            return {"ok": False, "error": "Truncated", "needed": 3, "got": len(report)}
        count = report[1]
        complete = bool(report[2] & 1)
        if count > MULTI_UPDATE_SLOTS:
            return {"ok": False, "error": "TooManyLamps", "count": count, "slots": MULTI_UPDATE_SLOTS}
        needed = MULTI_UPDATE_REPORT_BYTES
        if len(report) < needed:
            return {"ok": False, "error": "Truncated", "needed": needed, "got": len(report)}
        lamps = []
        rgbi_base = 3 + MULTI_UPDATE_SLOTS * 2
        for index in range(count):
            lamp_id = struct.unpack("<H", report[3 + index * 2:5 + index * 2])[0]
            if lamp_id >= lamp_count:
                return {"ok": False, "error": "LampOutOfRange", "lamp": lamp_id, "count": lamp_count}
            c = rgbi_base + index * 4
            lamps.append([lamp_id, report[c], report[c + 1], report[c + 2], report[c + 3]])
        return {"ok": True, "kind": "multi", "complete": complete, "lamps": lamps}
    if rid == RID["RANGE_UPDATE"]:
        if len(report) < 9:
            return {"ok": False, "error": "Truncated", "needed": 9, "got": len(report)}
        complete = bool(report[1] & 1)
        start = struct.unpack("<H", report[2:4])[0]
        end = struct.unpack("<H", report[4:6])[0]
        rgb = list(report[6:9])
        intensity = report[9] if len(report) >= 10 else 255
        if start > end or end >= lamp_count:
            return {"ok": False, "error": "BadRange", "start": start, "end": end, "count": lamp_count}
        lamps = [[lamp, rgb[0], rgb[1], rgb[2], intensity] for lamp in range(start, end + 1)]
        return {"ok": True, "kind": "range", "complete": complete, "lamps": lamps}
    return {"ok": False, "error": "UnknownReport", "register": rid}


def build_cases():
    cases = []

    def add(name, report, lamp_count=63, layout="interleaved", note=""):
        cases.append({
            "name": name,
            "lamp_count": lamp_count,
            "layout": layout,
            "report_hex": report.hex(),
            "report_len": len(report),
            "expect": decode_update(report, lamp_count, layout),
            "note": note,
        })

    add("multi_two_lamps_complete",
        encode_multi([(0, [255, 0, 0], 255), (5, [0, 128, 255], 200)], True),
        note="protocol.rs a_multi_update_round_trips")
    add("multi_complete_flag_clear",
        encode_multi([(1, [1, 2, 3], 255)], False),
        note="bit 0 of LampUpdateFlags only")
    add("multi_full_8_slots",
        encode_multi([(i, [i * 10, 255 - i * 10, 7], 255) for i in range(8)], True),
        note="the full 8-slot Feature report (51 bytes)")
    add("multi_zero_lamps_complete",
        encode_multi([], True),
        note="a host re-applying the frame; legal, changes nothing")
    add("multi_truncated_tail",
        encode_multi([(0, [1, 2, 3], 255), (1, [4, 5, 6], 255)], True)[:-3],
        note="truncated 51-byte report -- needed 51, got 48")
    add("multi_count_above_slots",
        bytes([RID["MULTI_UPDATE"], 9, 1]) + bytes(MULTI_UPDATE_REPORT_BYTES - 3),
        note="count byte itself is out of contract")
    add("multi_lamp_id_out_of_range",
        encode_multi([(200, [1, 2, 3], 255)], True),
        note="200 on a 63-lamp device")
    add("multi_lamp_id_at_count_boundary",
        encode_multi([(63, [1, 2, 3], 255)], True),
        note="id == lamp_count is out of range, not the last lamp")
    add("multi_two_byte_header_only",
        bytes([RID["MULTI_UPDATE"], 0]),
        note="shorter than the flags+count header")
    add("range_three_lamps",
        encode_range(2, 4, [10, 20, 30], True),
        note="protocol.rs a_range_update_expands_to_every_lamp_in_the_range")
    add("range_with_intensity_byte",
        encode_range(2, 4, [10, 20, 30], True, intensity=127),
        note="the byte the descriptor declares as IntensityUpdateChannel")
    add("range_inverted",
        encode_range(5, 2, [1, 2, 3], False),
        note="5..=2 is backwards")
    add("range_end_at_count",
        encode_range(60, 63, [1, 2, 3], True),
        note="end == lamp_count is one past the last lamp")
    add("range_truncated",
        encode_range(0, 2, [1, 2, 3], True)[:7],
        note="no room for the blue channel")
    add("unknown_report_id",
        bytes([0x99, 0, 0]),
        note="neither multi nor range")
    add("empty_report",
        b"",
        note="must be an error, not a read of report[0]")

    # control report
    cases.append({
        "name": "control_autonomous_on",
        "kind": "control",
        "report_hex": bytes([RID["CONTROL"], 1]).hex(),
        "report_len": 2,
        "expect": {"ok": True, "autonomous": True},
        "note": "report id 6, one byte of state",
    })
    cases.append({
        "name": "control_autonomous_off",
        "kind": "control",
        "report_hex": bytes([RID["CONTROL"], 0]).hex(),
        "report_len": 2,
        "expect": {"ok": True, "autonomous": False},
        "note": "flags byte 0",
    })
    cases.append({
        "name": "control_truncated",
        "kind": "control",
        "report_hex": bytes([RID["CONTROL"]]).hex(),
        "report_len": 1,
        "expect": {"ok": False, "error": "Truncated", "needed": 2, "got": 1},
        "note": "report id alone is not a control report",
    })
    cases.append({
        "name": "control_wrong_id",
        "kind": "control",
        "report_hex": bytes([0x07, 1]).hex(),
        "report_len": 2,
        "expect": {"ok": False, "error": "UnknownReport", "register": 0x07},
        "note": "0x07 is not one of the six report ids, so a control decode must reject it",
    })
    return cases


def _grouped_multi(lamps, complete):
    """Pack the descriptor's parallel-array order: all ids, then all R, G, B, I."""
    count = len(lamps)
    out = bytearray([RID["MULTI_UPDATE"], 1 if complete else 0, count])
    for (lamp_id, _rgb, _i) in lamps:
        out += struct.pack("<H", lamp_id)
    for channel in range(3):
        for (_lamp_id, rgb, _i) in lamps:
            out.append(rgb[channel])
    for (_lamp_id, _rgb, intensity) in lamps:
        out.append(intensity)
    return bytes(out)


ERROR_CODES = {
    "Empty": "ATK_STATUS_ERR_EMPTY",
    "UnknownReport": "ATK_STATUS_ERR_UNKNOWN_REPORT",
    "Truncated": "ATK_STATUS_ERR_TRUNCATED",
    "LampOutOfRange": "ATK_STATUS_ERR_LAMP_OUT_OF_RANGE",
    "BadRange": "ATK_STATUS_ERR_BAD_RANGE",
    "TooManyLamps": "ATK_STATUS_ERR_TOO_MANY_LAMPS",
}


def fnv1a64(data):
    value = 0xCBF29CE484222325
    for byte in data:
        value ^= byte
        value = (value * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return value


def c_array(values):
    return ", ".join("0x%02X" % b for b in values)


def write_vectors_header(path, cases, pad, nopad):
    lines = []
    lines.append("""/* AUTOGENERATED by tools/gen_assets.py -- do not edit by hand.
 *
 * The C++ form of tests/vectors.json: same cases, same expectations, ready to
 * compile against driver/AtkLampProtocol.c so the vectors exercise the code the
 * driver actually runs.
 */

#ifndef ATK_TEST_VECTORS_H
#define ATK_TEST_VECTORS_H

#include "AtkLampProtocol.h"

typedef struct _ATK_TEST_LAMP {
    unsigned short LampId;
    unsigned char  Red;
    unsigned char  Green;
    unsigned char  Blue;
    unsigned char  Intensity;
} ATK_TEST_LAMP;

#define ATK_TEST_KIND_UPDATE  0
#define ATK_TEST_KIND_CONTROL 1

typedef struct _ATK_TEST_CASE {
    const char*          Name;
    unsigned short      LampCount;
    int                 Layout;
    int                 Kind;
    const unsigned char* Report;
    unsigned            ReportLen;
    int                 ExpectOk;
    int                 Error;
    unsigned            Needed;
    unsigned            Got;
    unsigned            BadLamp;
    unsigned            BadStart;
    unsigned            BadEnd;
    unsigned            BadCount;
    unsigned            Register;
    unsigned            Complete;
    int                 Autonomous;
    const ATK_TEST_LAMP* Lamps;
    unsigned            LampLen;
} ATK_TEST_CASE;
""")

    bodies = []
    rows = []
    for index, case in enumerate(cases):
        slug = "vec_%02d_%s" % (index, case["name"])
        report = bytes.fromhex(case["report_hex"])
        bodies.append("static const unsigned char %s_report[%d] = { %s };"
                      % (slug, max(1, len(report)), c_array(report) if report else "0x00"))
        expect = case["expect"]
        lamps = expect.get("lamps") or []
        if lamps:
            bodies.append("static const ATK_TEST_LAMP %s_lamps[%d] = {" % (slug, len(lamps)))
            for lamp in lamps:
                bodies.append("    { %d, %d, %d, %d, %d }," % tuple(lamp))
            bodies.append("};")
            lamps_ref = "%s_lamps" % slug
        else:
            lamps_ref = "0"

        kind = "ATK_TEST_KIND_CONTROL" if case.get("kind") == "control" else "ATK_TEST_KIND_UPDATE"
        if expect.get("ok"):
            error = "ATK_STATUS_OK"
            needed = got = bad_lamp = bad_start = bad_end = bad_count = register = 0
        else:
            error = ERROR_CODES[expect["error"]]
            needed = expect.get("needed", 0)
            got = expect.get("got", 0)
            bad_lamp = expect.get("lamp", 0)
            bad_start = expect.get("start", 0)
            bad_end = expect.get("end", 0)
            bad_count = expect.get("count", 0) if expect["error"] == "TooManyLamps" else 0
            register = expect.get("register", 0)

        rows.append(
            "    { \"%s\", %d, %d, %s,\n      %s_report, %d, %d, %s,\n"
            "      %d, %d, %d, %d, %d, %d, %d, %d, %d, %s, %d }," % (
                case["name"], case.get("lamp_count", 63),
                1 if case.get("layout") == "grouped" else 0, kind,
                slug, len(report),
                1 if expect.get("ok") else 0, error,
                needed, got, bad_lamp, bad_start, bad_end, bad_count, register,
                1 if expect.get("complete") else 0,
                1 if expect.get("autonomous") else 0,
                lamps_ref, len(lamps)))

    lines.append("\n".join(bodies))
    lines.append("")
    lines.append("#define ATK_TEST_CASE_COUNT %d" % len(cases))
    lines.append("static const ATK_TEST_CASE AtkTestCases[ATK_TEST_CASE_COUNT] = {")
    lines.append("\n".join(rows))
    lines.append("};")
    lines.append("")
    lines.append("/* FNV-1a 64 of the descriptor arrays, so a regenerated descriptor that")
    lines.append(" * changed at all fails the build rather than looking fine. */")
    lines.append("#define ATK_DESCRIPTOR_PAD_FNV1A64   0x%016XULL" % fnv1a64(pad))
    lines.append("#define ATK_DESCRIPTOR_NOPAD_FNV1A64 0x%016XULL" % fnv1a64(nopad))
    lines.append("")
    lines.append("#endif /* ATK_TEST_VECTORS_H */")
    lines.append("")

    with open(path, "w", encoding="ascii", newline="\n") as handle:
        handle.write("\n".join(lines))


def write_vectors(path, cases, descriptor, nopad):
    payload = {
        "schema": 1,
        "source": "native/crates/lamparray/src/{protocol,descriptor}.rs",
        "lamp_counts": [63, 126],
        "multi_update_slots": MULTI_UPDATE_SLOTS,
        "lamp_entry_bytes": LAMP_ENTRY_BYTES,
        "multi_update_report_bytes": MULTI_UPDATE_REPORT_BYTES,
        "report_ids": RID,
        "report_lengths": {
            "attributes": 20,
            "attributes_request": 3,
            "attributes_response": 23,
            "multi_update_full": MULTI_UPDATE_REPORT_BYTES,
            "range_update": 10,
            "control": 2,
        },
        "descriptor": {
            "pad_hex": descriptor.hex(),
            "pad_len": len(descriptor),
            "pad_sha256": hashlib.sha256(descriptor).hexdigest(),
            "nopad_hex": nopad.hex(),
            "nopad_len": len(nopad),
            "nopad_sha256": hashlib.sha256(nopad).hexdigest(),
            "multi_update_bits": 194 * 8,
        },
        "cases": cases,
    }
    with open(path, "w", encoding="ascii", newline="\n") as handle:
        json.dump(payload, handle, indent=2, sort_keys=False)
        handle.write("\n")


def main():
    items = build_items()
    pad_bytes, pad_lines = emit_descriptor(items, drop_pad=False)
    nopad_bytes, nopad_lines = emit_descriptor(items, drop_pad=True)

    keys = keyboard_63()
    dual = dual_led_126(keys)
    problems = validate(keys, BOARD_WIDTH_UM, BOARD_HEIGHT_UM, 63) + \
        validate(dual, BOARD_WIDTH_UM, BOARD_HEIGHT_UM, 126)
    if problems:
        raise SystemExit("topology is invalid: %s" % problems)

    write_descriptor_header(os.path.join(BASE, "descriptor", "AtkLampArrayReportDescriptor.h"),
                            pad_bytes, pad_lines, nopad_bytes, nopad_lines)
    write_topology_header(os.path.join(BASE, "driver", "AtkLampTopologyTable.h"), keys, dual)
    cases = build_cases()
    write_vectors(os.path.join(BASE, "tests", "vectors.json"), cases,
                  pad_bytes, nopad_bytes)
    write_vectors_header(os.path.join(BASE, "tests", "vectors.h"), cases,
                         pad_bytes, nopad_bytes)

    print("descriptor: %d bytes (pad), %d bytes (no pad)" % (len(pad_bytes), len(nopad_bytes)))
    print("descriptor sha256: %s" % hashlib.sha256(pad_bytes).hexdigest())
    print("lamps: %d / %d" % (len(keys), len(dual)))
    print("first 8 bytes:", " ".join("%02X" % b for b in pad_bytes[:8]))


if __name__ == "__main__":
    main()
