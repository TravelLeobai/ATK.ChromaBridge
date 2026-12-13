#!/usr/bin/env python3
"""Generate the FUZZY63 V2 device definitions.

The physical layout below is a 63-key left-shifted 64% ANSI sketch derived from
the vendor's published description (63 keys, 64% left-shifted, arrow cluster,
two light positions per key). The matrix coordinates are a *modelling choice*,
not a measurement: every parameter this script emits is tagged `assumed` unless
it was published by the vendor.

Run:  py -3 tools/gen_device_models.py
"""

from __future__ import annotations

import json
import pathlib

# (code, label, x, y, w) in key units. y is the layout row.
ROWS: list[list[tuple[str, str, float, float, float]]] = [
    # row 0 — function/number row
    [("Escape", "Esc", 0.0, 0.0, 1.0)]
    + [(f"Digit{d}", d, 2.0 + i, 0.0, 1.0) for i, d in enumerate("1234567890")]
    + [
        ("Minus", "-", 12.0, 0.0, 1.0),
        ("Equal", "=", 13.0, 0.0, 1.0),
        ("Backspace", "\u232b", 14.0, 0.0, 2.0),
    ],
    # row 1 — tab row
    [
        ("Tab", "Tab", 0.0, 1.0, 1.5),
        *[(f"Key{k}", k, 1.5 + i, 1.0, 1.0) for i, k in enumerate("QWERTYUIOP")],
        ("BracketLeft", "[", 11.5, 1.0, 1.0),
        ("BracketRight", "]", 12.5, 1.0, 1.0),
        ("Backslash", "\\", 13.5, 1.0, 1.5),
    ],
    # row 2 — caps row
    [
        ("CapsLock", "Caps", 0.0, 2.0, 1.75),
        *[(f"Key{k}", k, 1.75 + i, 2.0, 1.0) for i, k in enumerate("ASDFGHJKL")],
        ("Semicolon", ";", 10.75, 2.0, 1.0),
        ("Quote", "'", 11.75, 2.0, 1.0),
        ("Enter", "\u23ce", 12.75, 2.0, 2.25),
    ],
    # row 3 — shift row, arrow up above the down arrow
    [
        ("ShiftLeft", "Shift", 0.0, 3.0, 2.25),
        *[(f"Key{k}", k, 2.25 + i, 3.0, 1.0) for i, k in enumerate("ZXCVBNM")],
        ("Comma", ",", 9.25, 3.0, 1.0),
        ("Period", ".", 10.25, 3.0, 1.0),
        ("Slash", "/", 11.25, 3.0, 1.0),
        ("ShiftRight", "Shift", 12.25, 3.0, 1.0),
        ("ArrowUp", "\u2191", 13.25, 3.0, 1.0),
    ],
    # row 4 — bottom row, inverted-T arrow cluster bottom right
    [
        ("ControlLeft", "Ctrl", 0.0, 4.0, 1.25),
        ("MetaLeft", "Win", 1.25, 4.0, 1.0),
        ("AltLeft", "Alt", 2.25, 4.0, 1.25),
        ("Space", "", 3.5, 4.0, 6.5),
        ("AltRight", "Alt", 10.0, 4.0, 1.25),
        ("Fn", "Fn", 11.25, 4.0, 1.0),
        ("ArrowLeft", "\u2190", 12.25, 4.0, 1.0),
        ("ArrowDown", "\u2193", 13.25, 4.0, 1.0),
        ("ArrowRight", "\u2192", 14.25, 4.0, 1.0),
    ],
]

MATRIX_ROWS = 5
MATRIX_COLS = 15


def build_keys() -> list[dict]:
    keys: list[dict] = []
    led = 0
    for row_index, row in enumerate(ROWS):
        for col_index, (code, label, x, y, w) in enumerate(row):
            keys.append(
                {
                    "row": row_index,
                    "col": col_index,
                    "code": code,
                    "label": label,
                    "x": round(x, 2),
                    "y": round(y, 2),
                    "w": w,
                    "h": 1.0,
                    "ledUpper": led,
                    "ledLower": led + 1,
                }
            )
            led += 2
    return keys


def build_model(model_id: str, display_name: str, mock: bool) -> dict:
    keys = build_keys()
    led_count = len(keys) * 2

    transport = (
        {
            "kind": "mock",
            "baseLatencyUs": 900,
            "dropRate": 0.0,
        }
        if mock
        else {
            "kind": "atk-via-raw-hid",
            # 0x373B is the ATK / VELOTA / EDGE vendor id, confirmed from the
            # upstream catalog. The FUZZY63 V2 product id is NOT among the 108
            # catalogued ids, so it is deliberately left empty: discovery then
            # matches on the collection plus the product string and says so.
            "vendorId": 0x373B,
            "productIds": [],
            "usagePage": 0xFF60,
            "usage": 0x61,
            "reportId": 0,
            "frameLength": 32,
            "productStringHints": ["FUZZY"],
            "manufacturerStringHints": [],
        }
    )

    return {
        "schemaVersion": 1,
        "id": model_id,
        "displayName": display_name,
        "vendor": "ATK VELOTA",
        "summary": (
            "63-key left-shifted 64% Hall-effect board, two light positions per key. "
            "Simulated copy: no USB traffic leaves this process."
            if mock
            else "63-key left-shifted 64% Hall-effect board, two light positions per key."
        ),
        "transport": transport,
        "identity": {
            "rows": MATRIX_ROWS,
            "cols": MATRIX_COLS,
            "widthU": 16.0,
            "matrixEvidence": "family-reference",
            "productIdEvidence": "assumed",
        },
        "lighting": {
            "ledCount": led_count,
            "ledTopology": "vertical-dual",
            "channelOrder": "rgb",
            "maxUpdateRateHz": 60,
            "realtime": "unverified" if mock else "unsupported",
            "persistent": False,
            "requiresExplicitSave": True,
            "evidence": "assumed",
            "notes": (
                "LED numbering is assigned sequentially (upper = 2i, lower = 2i + 1) as a "
                "starting hypothesis. It has to be calibrated against the board: press a key "
                "in the calibration view and confirm which two LEDs answer."
            ),
        },
        "keys": keys,
        "pendingVerification": [
            "USB product id for FUZZY63 V2 (not in the 108-entry catalogued id list)",
            "Whether the configuration collection is 0xFF60:0x61 on this revision",
            "Physical LED order, and whether upper/lower are interleaved or split",
            "Whether channel 0x4B key lighting indices match the layout order",
            "Whether lighting writes land in RAM only, and what commits them to flash",
            "Achievable per-LED write rate over the configuration endpoint",
            "Whether any real-time lighting mode exists beyond per-key writes",
        ],
    }


def main() -> None:
    root = pathlib.Path(__file__).resolve().parent.parent
    out = root / "assets" / "devices"
    out.mkdir(parents=True, exist_ok=True)

    for model_id, name, filename, mock in [
        ("velota-fuzzy63-v2", "ATK VELOTA FUZZY63 V2", "velota-fuzzy63-v2.json", False),
        (
            "velota-fuzzy63-v2-mock",
            "ATK VELOTA FUZZY63 V2 (simulated)",
            "velota-fuzzy63-v2-mock.json",
            True,
        ),
    ]:
        payload = build_model(model_id, name, mock)
        path = out / filename
        path.write_text(
            json.dumps(payload, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
        )
        print(f"wrote {path} ({len(payload['keys'])} keys, {payload['lighting']['ledCount']} LEDs)")


if __name__ == "__main__":
    main()
