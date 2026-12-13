# Report descriptor

`AtkLampArrayReportDescriptor.h` is generated, not typed. It contains two byte
arrays and the lengths of both:

| array | length | what it is |
|---|---|---|
| `AtkLampArrayReportDescriptorPad` | **407** | byte-for-byte what `native/crates/lamparray/src/descriptor.rs` emits today, including the one padding byte its `attributes_padding()` adds |
| `AtkLampArrayReportDescriptorNoPad` | **401** | the same descriptor with that padding item removed |

`ATK_LAMPARRAY_DESCRIPTOR_VARIANT` picks one; the driver defaults to the pad
variant, because the assignment for this directory is "identical to
`descriptor.rs`" and that is what the Rust code produces. The no-pad variant
exists because the pad is almost certainly a bug — see [The three
discrepancies](#the-three-discrepancies). Flipping it is one line in
`driver/Device.h` (nothing else) once `descriptor.rs` is settled.

SHA-256 of the generated array, for a reviewer who wants to confirm a
regeneration changed nothing:

```
pad   14e8541df83dafaf99bca0af6e5ccea687d2ff7cc47ac8fda1406d577b3b9bad
nopad (see tests/vectors.json -> descriptor.nopad_sha256)
```

Regenerate with:

```
python3 tools/gen_assets.py
```

## How the correspondence was established

Three independent statements, in increasing strength:

1. **Transcription.** `tools/gen_assets.py` re-implements `Item::encode` and
   writes `DescriptorBuilder::items()` in the same order, each item carrying the
   Rust expression that produced it in a comment. `git diff` of this header
   against `descriptor.rs` is reviewable line by line: every `push(Item::…)` in
   Rust has one array line, with the same tag and data.
2. **Re-decoding.** `tests/test_vectors.cpp` walks the generated array as a HID
   parser would (size/type/tag from the prefix byte, little-endian data), then
   re-encodes every item and requires the result to equal the input byte for
   byte. That is the same self-consistency test `descriptor.rs` runs on itself.
3. **Semantic assertions.** The same test then checks, on the decoded item
   stream:
   * the array starts `05 59 09 01 A1 01` — usage page 0x59, usage 0x01,
     application collection;
   * exactly six report IDs appear, each exactly once;
   * the declared multi-update payload is `194 * 8 = 1552` bits, i.e.
     `MULTI_UPDATE_REPORT_BYTES - 1` bytes, matching
     `protocol.rs::encode_multi_update`;
   * the declared control payload is 8 bits, the attributes-request payload 16
     bits, the attributes-response payload `22 * 8` bits;
   * there is **no input report** anywhere and **only** usage page 0x59, which
     is what keeps the device from enumerating as a keyboard;
   * a FNV-1a 64 of both arrays matches the value baked into `tests/vectors.h`.

## HID item encoding used

Short items only: bits 0–1 size (0/1/2/3 → 0/1/2/4 data bytes), bits 2–3 type
(0 main, 1 global, 2 local), bits 4–7 tag. `Item::encode` picks the smallest
size that holds the value and writes data little-endian. Two consequences worth
knowing when reading the array:

* a zero-valued item is one byte, e.g. `LogicalMinimum(0)` is `14`, not
  `15 00`;
* `ReportId(1)` is `85 01`, `Output(Data,Var,Abs)` is `91 02`,
  `Feature(Data,Var,Abs)` is `B1 02`, `EndCollection` is `C0`.

## Report layouts, as `protocol.rs` reads and writes them

Offsets below are **index into the byte array the encoder produces**, which
includes the report ID at `[0]`. This is the layout
`AtkLampProtocol.c` implements, and the layout the test vectors use.

### Report 1 — feature, `LampArrayAttributes` (20 bytes, 21 with the pad)

| offset | size | field | usage |
|---|---|---|---|
| 0 | 1 | report ID = 0x01 | — |
| 1 | 2 | `LampCount` | 0x03 |
| 3 | 4 | `BoundingBoxWidth` (µm) | 0x04 |
| 7 | 4 | `BoundingBoxHeight` | 0x05 |
| 11 | 4 | `BoundingBoxDepth` | 0x06 |
| 15 | 1 | `LampArrayKind` = 0x01 | 0x07 |
| 16 | 4 | `MinUpdateInterval` (µs) = 33333 | 0x08 |
| 20 | 1 | padding, only in the pad variant | — |

Descriptor declares 19 payload bytes (no-pad) or 20 (pad).

### Report 2 — feature, `LampArrayAttributesRequest` (3 bytes)

| offset | size | field |
|---|---|---|
| 0 | 1 | report ID = 0x02 |
| 1 | 2 | `LampId` (little-endian) |

### Report 3 — feature, `LampArrayAttributesResponse` (23 bytes)

| offset | size | field | usage |
|---|---|---|---|
| 0 | 1 | report ID = 0x03 | — |
| 1 | 2 | `LampId` | 0x21 |
| 3 | 4 | `PositionX` (signed µm) | 0x23 |
| 7 | 4 | `PositionY` | 0x24 |
| 11 | 4 | `PositionZ` | 0x25 |
| 15 | 2 | `LampPurposes` | 0x26 |
| 17 | 4 | `UpdateLatency` (µs) | 0x27 |
| 21 | 2 | `InputBinding` (0 = none) | 0x2D |

Descriptor declares 22 payload bytes — matches, no discrepancy here.

### Report 4 — output, `LampMultiUpdate` (195 bytes full)

| offset | size | field |
|---|---|---|
| 0 | 1 | report ID = 0x04 |
| 1 | 1 | `LampUpdateFlags`, bit 0 = `LampUpdateComplete` |
| 2 | 1 | lamp count, 0…32 |
| 3 + 6i | 2 | `LampId` of entry *i* |
| 5 + 6i | 1 | red |
| 6 + 6i | 1 | green |
| 7 + 6i | 1 | blue |
| 8 + 6i | 1 | intensity |

Descriptor declares 194 payload bytes — matches `3 + 32 × 6 − 1`, no
discrepancy. **The field order does disagree with the descriptor**: see below.

### Report 5 — output, `LampRangeUpdate` (9 or 10 bytes)

| offset | size | field |
|---|---|---|
| 0 | 1 | report ID = 0x05 |
| 1 | 1 | `LampUpdateFlags` |
| 2 | 2 | `LampIdStart` |
| 4 | 2 | `LampIdEnd` |
| 6 | 3 | red, green, blue |
| 9 | 1 | intensity — declared by the descriptor, not read by `protocol.rs` |

Descriptor declares 9 payload bytes; `protocol.rs::decode_update` demands 8 and
then indexes byte 8. See below.

### Report 6 — output, `LampArrayControl` (2 bytes)

| offset | size | field |
|---|---|---|
| 0 | 1 | report ID = 0x06 |
| 1 | 1 | `AutonomousMode`, bit 0 |

Descriptor declares 1 payload byte — matches.

## The three discrepancies

These are reported rather than papered over, because each one changes behaviour
on a real host. Nothing here was fixed in `native/` — that directory belongs to
someone else.

### 1. The attributes padding byte (cosmetic, one byte)

`descriptor.rs::attributes_padding()` returns `1`, so the descriptor declares
20 payload bytes for report 1 while `protocol.rs` writes and reads 19 (20
including the report ID). The LampArray usage tables describe 19. A host that
sizes its request from the descriptor will ask for 21 bytes; the driver answers
21 bytes whose first 20 are exactly `encode_array_attributes`'s output and whose
last byte is zero (`ATK_VLAMP_ATTRIBUTES_EXTRA_PAD`, fed from the same
`ATK_LAMPARRAY_DESCRIPTOR_VARIANT` switch as the descriptor array, so the two
cannot disagree).

**Suggested fix:** return `0` from `attributes_padding()`, and flip
`ATK_LAMPARRAY_DESCRIPTOR_VARIANT` to `ATK_LAMPARRAY_DESCRIPTOR_VARIANT_NOPAD`.

### 2. The range-update intensity byte (latent panic, one byte)

`decode_update` requires 8 bytes for a range update but then evaluates
`report[7]`…`report[8]`. With an 8-byte buffer that slice read is out of bounds;
in Rust that is a panic, not a wrong colour. It also silently drops the
intensity channel the descriptor declares.

**What the driver does:** `AtkDecodeOutputReport` requires 9 bytes and reads the
intensity byte when a tenth is present, defaulting to 255 when it is not — so
both the short form `protocol.rs` produces and the full form the descriptor
declares are accepted, and no read goes past the end of the buffer. The
one-byte-at-a-time truncation sweep in `tests/test_vectors.cpp` proves the
second half of that claim.

**Suggested fix:** `NEEDED = 9` in `decode_update`, and take the intensity from
`report[8]`.

### 3. Multi-update field order (behavioural, the important one)

The descriptor declares *parallel arrays*: 32 lamp IDs, then 32 reds, then 32
greens, then 32 blues, then 32 intensities. That is what `Report Size 16,
Report Count 32` means for a single `Usage(LampId)` — HID lays the fields out
one after another, and a host that follows the descriptor writes exactly that.

`protocol.rs::encode_multi_update` writes the opposite: one 6-byte record per
lamp (`id, r, g, b, i, id, r, g, b, i, …`). Both are self-consistent, so every
unit test inside `protocol.rs` passes; the disagreement only shows up when a
real host writes the descriptor's layout into the device.

**What the driver does:** both layouts are implemented in
`AtkDecodeOutputReport` (`ATK_LAYOUT_INTERLEAVED` / `ATK_LAYOUT_GROUPED`) and
the choice is one constant, `ATK_VLAMP_DEFAULT_LAYOUT` in `driver/Device.h`.
It defaults to interleaved because the brief says `protocol.rs` is the
authority, and there is a vector for the grouped layout
(`multi_grouped_layout` in `tests/vectors.json`) so whichever way it is
resolved the parsing is already tested.

**Suggested fix:** decide by observation, not by argument — capture one
`LampMultiUpdate` from `hidview`/`!hidkd` on a machine where this device
enumerates, and pick the layout that parse cleanly. If the host follows the
descriptor, the descriptor is right and `encode_multi_update` needs to write
parallel arrays.

## What the descriptor deliberately does not contain

* No input report, no button usage page, no keyboard or consumer collection.
  The application collection is `LampArray` (0x01) on the Lighting page alone,
  so installing this device cannot present a keyboard to the input stack.
* No `InputBinding` value other than what the topology provides; lamps whose
  key has no stable HID usage report `0`, which the usage tables allow.
