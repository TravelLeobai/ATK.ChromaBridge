//! The user-mode half of the virtual LampArray driver's IOCTL ABI.
//!
//! `drivers/ATK.VirtualLampArray/driver/` owns the device: it holds the HID
//! transport and one bounded frame queue, and nothing else. This module is the
//! only place in the bridge that knows what those structures look like on the
//! wire, so a change to the ABI has exactly one Rust file to touch.
//!
//! # Why bytes, not `#[repr(C)]`
//!
//! The obvious shortcut -- declare a `#[repr(C)]` twin of `ATK_VLAMP_FRAME` and
//! `transmute` the buffer through it -- is wrong here for two separate reasons:
//!
//! * the kernel structures are built out of `unsigned long` and `long`, which
//!   are 4 bytes under LLP64 but 8 under LP64, so the same `.h` means different
//!   things on different toolchains. A Rust struct cannot inherit that;
//! * a `#[repr(C)]` struct is a promise about *memory layout*, and the padding
//!   bytes inside it are uninitialised. Reading them back into a `u32` field
//!   would be reading indeterminate values even when the offsets line up.
//!
//! So every structure below is an offset table plus explicit little-endian reads
//! and writes. A decoder checks the buffer length before its first read and
//! returns [`DriverError::Truncated`] if the buffer is short; nothing here
//! indexes a slice without a bounds check, and `cargo test -p bridge-core
//! driver_ipc` exercises every truncation length of every output structure.
//!
//! # Offsets
//!
//! The tables are the natural MSVC x64 layout of the C structures, which is what
//! the driver writes: `Size`, then the fields in declaration order, with 4 bytes
//! of padding before `Timestamp100ns` in `ATK_VLAMP_FRAME` because an
//! `unsigned long long` needs 8-byte alignment. The used size is therefore 426
//! bytes and `sizeof` is 432. Both are named here; [`decode_frame`] accepts
//! anything from 426 bytes up, so a driver built with different tail padding
//! still decodes.
//!
//! These sizes come from the header and from `Device.c` (which fills the fields
//! one at a time, so the packing question never arises kernel-side), not from
//! compiling the header: there is no C toolchain on the machine this was written
//! on. The length checks are written so that being wrong about the six tail
//! padding bytes is not fatal -- a 426-byte prefix is all any decoder needs.
//!
//! # What is reused
//!
//! * [`lamparray::TopologyKind`] is the authority on what 63 and 126 mean, and
//!   [`lamparray::Topology`] supplies the bounding box and the minimum update
//!   interval the driver reports, so those numbers are not copied here.
//! * [`lamparray::descriptor::DescriptorBuilder`] builds the report descriptor
//!   the mock answers `GET_DESCRIPTOR` with: the same bytes VHF hands the HID
//!   stack.
//! * [`FrameLayout`] and [`FrameLayout::physical_index`] decide where a logical
//!   lamp lands in a physical frame; see [`LampArraySource`].
//!
//! # The Windows implementation is not here
//!
//! [`DriverClient`] has two implementations today: a mock, and a stand-in for
//! "the driver is not installed". The real one needs `DeviceIoControl` and so
//! belongs in a `#[cfg(windows)]` module; the shape it will take is written down
//! at the bottom of this file.

use std::collections::VecDeque;

use lamparray::{Topology, TopologyKind};
use lighting_engine::FrameLayout;

/// `ATK_VLAMP_ABI_VERSION`. Bumped whenever a structure below changes shape.
pub const ABI_VERSION: u32 = 2;

/// `ATK_VLAMP_MAX_LAMPS`: the colour box in `ATK_VLAMP_FRAME` is always this
/// wide, whatever the current topology is.
pub const MAX_LAMPS: usize = 126;

/// `ATK_VLAMP_RING_SLOTS`: how many committed frames the driver holds before it
/// starts overwriting the oldest.
pub const RING_SLOTS: usize = 8;

/// `ATK_VLAMP_FRAME.Flags`.
///
/// Hand-rolled rather than pulled from a bitflags crate: three bits and one
/// `union` is the whole requirement, and bridge-core does not depend on one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FrameFlags(u32);

impl FrameFlags {
    /// `ATK_VLAMP_FRAME_COMPLETE`: `LampUpdateComplete` was set on the report
    /// that closed the batch.
    pub const COMPLETE: FrameFlags = FrameFlags(0x0000_0001);
    /// `ATK_VLAMP_FRAME_AFTER_PARTIAL`: a batch was already open when this one
    /// completed, i.e. the host refined a frame instead of finishing it.
    pub const AFTER_PARTIAL: FrameFlags = FrameFlags(0x0000_0002);
    /// `ATK_VLAMP_FRAME_AUTONOMOUS`: the host had `AutonomousMode` on.
    pub const AUTONOMOUS: FrameFlags = FrameFlags(0x0000_0004);

    pub const fn empty() -> Self {
        Self(0)
    }

    pub const fn from_bits(bits: u32) -> Self {
        Self(bits)
    }

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub const fn contains(self, other: FrameFlags) -> bool {
        self.0 & other.0 == other.0
    }

    pub const fn union(self, other: FrameFlags) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl std::ops::BitOr for FrameFlags {
    type Output = FrameFlags;

    fn bitor(self, other: FrameFlags) -> FrameFlags {
        self.union(other)
    }
}

impl std::ops::BitOrAssign for FrameFlags {
    fn bitor_assign(&mut self, other: FrameFlags) {
        self.0 |= other.0;
    }
}

// ---------------------------------------------------------------------------
// errors
// ---------------------------------------------------------------------------

/// Why a call failed.
///
/// The variants mirror the NTSTATUS values the driver returns, because the
/// Windows client has to translate them and the mapping should live in one
/// place instead of being guessed at each call site.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DriverError {
    /// `ERROR_FILE_NOT_FOUND` from `CreateFileW`: the driver is not installed.
    #[error("the virtual LampArray driver is not installed")]
    NotInstalled,
    /// `STATUS_NOT_FOUND`: the frame queue is empty. Never blocks; retry.
    #[error("no unread frame in the driver queue")]
    NotFound,
    /// The driver no longer implements this command.
    ///
    /// ABI v2 retired the two private write ioctls: the standard HID LampArray
    /// path owns AutonomousMode, and topology is fixed at install time. An old
    /// caller must be told that plainly, not be handed an unrelated failure.
    #[error("{what} is not supported by this driver (ABI v2 retired it)")]
    NotSupported { what: &'static str },
    /// `STATUS_BUFFER_TOO_SMALL`, or a short buffer: `needed` bytes were wanted.
    #[error("{what} needs {needed} bytes, the buffer holds {got}")]
    Truncated {
        what: &'static str,
        needed: usize,
        got: usize,
    },
    /// `STATUS_REVISION_MISMATCH`: the declared `Size` does not fit this build.
    #[error("{what} declares {found} bytes, this build speaks {expected}")]
    WrongSize {
        what: &'static str,
        found: u32,
        expected: u32,
    },
    /// `STATUS_REVISION_MISMATCH`: the structure is from another ABI revision.
    #[error("ABI version {found} is not {expected}; the driver and this build disagree")]
    RevisionMismatch { found: u32, expected: u32 },
    /// A lamp count that is not one of the two topologies this device has.
    #[error("{found} lamps is not a topology this device has (63 or 126)")]
    BadLampCount { found: u16 },
    /// A `TopologyKind` value with no meaning.
    #[error("topology selector {found} selects no known topology")]
    BadTopology { found: u32 },
    /// `AutonomousMode` outside its 0/1 domain.
    #[error("autonomous mode {found} is neither 0 nor 1")]
    BadAutonomousMode { found: u32 },
    /// A frame's colour count does not match the geometry it is read for.
    #[error("the frame carries {found} colours, this geometry needs {expected}")]
    ColourCountMismatch { found: usize, expected: usize },
    /// A [`FrameLayout`] that cannot describe this board.
    #[error("{planes} plane(s) of {leds_per_plane} LEDs cannot be mapped to a frame")]
    UnsupportedLayout {
        planes: usize,
        leds_per_plane: usize,
    },
    /// More descriptor bytes than one buffered IOCTL will carry.
    #[error("the descriptor is {found} bytes, more than the {limit} this transport carries")]
    DescriptorTooLong { found: usize, limit: usize },
    /// Anything else the operating system said, verbatim.
    #[error("{0}")]
    Os(String),
}

/// Upper bound on report-descriptor bytes.
///
/// The descriptor for this device is a few hundred bytes: one lighting
/// collection with 32 multi-update slots. 4 KiB is far above that and still
/// small enough that a corrupt length cannot make a caller allocate something
/// absurd.
pub const DESCRIPTOR_MAX_BYTES: usize = 4096;

// ---------------------------------------------------------------------------
// bounded reading and writing
// ---------------------------------------------------------------------------

/// A bounds-checked little-endian reader over one IOCTL buffer.
///
/// Every accessor returns a `Result`; there is no indexing that can panic, and
/// `what` travels with the reader so the error names the structure that was
/// short.
#[derive(Debug, Clone, Copy)]
struct Reader<'a> {
    data: &'a [u8],
    what: &'static str,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8], what: &'static str) -> Self {
        Self { data, what }
    }

    fn truncated(&self, needed: usize) -> DriverError {
        DriverError::Truncated {
            what: self.what,
            needed,
            got: self.data.len(),
        }
    }

    /// The `len` bytes at `at`, or a structured error.
    fn slice(&self, at: usize, len: usize) -> Result<&'a [u8], DriverError> {
        let end = at
            .checked_add(len)
            .ok_or_else(|| self.truncated(usize::MAX))?;
        self.data.get(at..end).ok_or_else(|| self.truncated(end))
    }

    fn u8(&self, at: usize) -> Result<u8, DriverError> {
        let bytes = self.slice(at, 1)?;
        Ok(bytes[0])
    }

    fn u16(&self, at: usize) -> Result<u16, DriverError> {
        let bytes = self.slice(at, 2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn u32(&self, at: usize) -> Result<u32, DriverError> {
        let bytes = self.slice(at, 4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn i32(&self, at: usize) -> Result<i32, DriverError> {
        self.u32(at).map(|value| value as i32)
    }

    fn u64(&self, at: usize) -> Result<u64, DriverError> {
        let bytes = self.slice(at, 8)?;
        Ok(u64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]))
    }

    /// The ABI guard every structure starts with.
    fn check_abi(&self) -> Result<(), DriverError> {
        let found = self.u32(4)?;
        if found != ABI_VERSION {
            return Err(DriverError::RevisionMismatch {
                found,
                expected: ABI_VERSION,
            });
        }
        Ok(())
    }

    /// For structures the driver fills in: `Size` is what the driver thinks the
    /// structure is.
    ///
    /// Requiring equality would be right for a frozen ABI and wrong the moment
    /// the driver carries tail padding -- `sizeof` is 416 for the frame while
    /// only 410 bytes carry data -- so the check is a lower bound, which is also
    /// what catches a buffer written by an older, shorter structure.
    fn size_at_least(&self, expected: usize) -> Result<(), DriverError> {
        let found = self.u32(0)?;
        if (found as usize) < expected {
            return Err(DriverError::WrongSize {
                what: self.what,
                found,
                expected: expected as u32,
            });
        }
        Ok(())
    }

    /// For structures the caller fills in: here `Size` is the caller's own
    /// declaration, and the driver treats a mismatch as
    /// `STATUS_REVISION_MISMATCH` (`Device.c`, `AtkVlampIoctlSetAutonomous`), so
    /// it has to be exact.
    fn size_exactly(&self, expected: usize) -> Result<(), DriverError> {
        let found = self.u32(0)?;
        if found as usize != expected {
            return Err(DriverError::WrongSize {
                what: self.what,
                found,
                expected: expected as u32,
            });
        }
        Ok(())
    }
}

/// Little-endian writers at a fixed offset.
///
/// Out-of-range writes are dropped rather than panicking: the offsets and the
/// buffer length are two constants that a test pins together, so a mismatch is a
/// failing round-trip in CI, not a crash in the field.
fn put_u8(out: &mut [u8], at: usize, value: u8) {
    if let Some(slot) = out.get_mut(at) {
        *slot = value;
    }
}

fn put_u16(out: &mut [u8], at: usize, value: u16) {
    if let Some(slot) = out.get_mut(at..at + 2) {
        slot.copy_from_slice(&value.to_le_bytes());
    }
}

fn put_u32(out: &mut [u8], at: usize, value: u32) {
    if let Some(slot) = out.get_mut(at..at + 4) {
        slot.copy_from_slice(&value.to_le_bytes());
    }
}

fn put_i32(out: &mut [u8], at: usize, value: i32) {
    if let Some(slot) = out.get_mut(at..at + 4) {
        slot.copy_from_slice(&value.to_le_bytes());
    }
}

fn put_u64(out: &mut [u8], at: usize, value: u64) {
    if let Some(slot) = out.get_mut(at..at + 8) {
        slot.copy_from_slice(&value.to_le_bytes());
    }
}

/// `bool` in a `unsigned short` field. Written out rather than going through
/// `From<bool>`, which only exists for `u8`.
fn bool_u16(value: bool) -> u16 {
    if value {
        1
    } else {
        0
    }
}

/// `bool` in a `unsigned long` field.
fn bool_u32(value: bool) -> u32 {
    if value {
        1
    } else {
        0
    }
}

// ---------------------------------------------------------------------------
// topology selectors
// ---------------------------------------------------------------------------

/// `ATK_VLAMP_TOPOLOGY_KEYBOARD_63`.
const TOPOLOGY_MARKER_KEYBOARD_63: u32 = 0;
/// `ATK_VLAMP_TOPOLOGY_DUAL_LED_126`.
const TOPOLOGY_MARKER_DUAL_LED_126: u32 = 1;

/// The wire value for a topology.
///
/// The driver stores and returns `TopologyKind` itself (`Device.c`,
/// `AtkVlampIoctlSetTopology` and `AtkVlampIoctlGetInfo`), so the wire value is
/// the 0/1 enum and not the lamp count. This function and [`topology_for_marker`]
/// are the only two places that know that: if the driver ever starts writing 63
/// and 126 into the field, they are what change.
pub fn marker_for_topology(kind: TopologyKind) -> u32 {
    match kind {
        TopologyKind::Keyboard63 => TOPOLOGY_MARKER_KEYBOARD_63,
        TopologyKind::DualLed126 => TOPOLOGY_MARKER_DUAL_LED_126,
    }
}

/// The topology a wire value selects, or [`DriverError::BadTopology`].
///
/// 0 is a *valid* selector -- it is `ATK_VLAMP_TOPOLOGY_KEYBOARD_63`, the
/// default topology -- so a decoder that rejected 0 would reject every driver
/// that has not been switched to 126 lamps. What the driver refuses is a value
/// that selects neither topology (2, 64, 999, ...), and so does this.
pub fn topology_for_marker(marker: u32) -> Result<TopologyKind, DriverError> {
    match marker {
        TOPOLOGY_MARKER_KEYBOARD_63 => Ok(TopologyKind::Keyboard63),
        TOPOLOGY_MARKER_DUAL_LED_126 => Ok(TopologyKind::DualLed126),
        other => Err(DriverError::BadTopology { found: other }),
    }
}

/// The topology whose lamp count is `count`, or `None`.
///
/// The numbers come from [`TopologyKind::lamp_count`], not from literals here.
pub fn topology_for_lamp_count(count: u16) -> Option<TopologyKind> {
    TopologyKind::all()
        .into_iter()
        .find(|kind| kind.lamp_count() == count as usize)
}

// ---------------------------------------------------------------------------
// ATK_VLAMP_DEVICE_INFO -- IOCTL_ATK_VLAMP_GET_INFO
// ---------------------------------------------------------------------------

/// `sizeof(ATK_VLAMP_DEVICE_INFO)`.
pub const DEVICE_INFO_WIRE_BYTES: usize = 60;

mod info_offset {
    pub const SIZE: usize = 0;
    pub const ABI: usize = 4;
    pub const LAMP_COUNT: usize = 8;
    pub const TOPOLOGY_KIND: usize = 10;
    pub const ARRAY_KIND: usize = 12;
    pub const AUTONOMOUS_MODE: usize = 14;
    pub const MIN_UPDATE_INTERVAL_US: usize = 16;
    pub const BOUNDING_WIDTH_UM: usize = 20;
    pub const BOUNDING_HEIGHT_UM: usize = 24;
    pub const BOUNDING_DEPTH_UM: usize = 28;
    pub const COMMITTED_FRAMES: usize = 32;
    pub const DROPPED_FRAMES: usize = 36;
    pub const PARTIAL_BATCHES: usize = 40;
    pub const REJECTED_REPORTS: usize = 44;
    pub const LAST_REJECTED_STATUS: usize = 48;
    pub const LAST_REJECTED_REPORT_ID: usize = 52;
    pub const PENDING_FRAMES: usize = 56;
}

/// Everything the device answers about itself, and nothing about the frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub abi_version: u32,
    /// 63 or 126.
    pub lamp_count: u16,
    pub topology: TopologyKind,
    /// `LampArrayKind`; 1 is a keyboard.
    pub array_kind: u16,
    /// `AutonomousMode`: the host is animating the device itself.
    pub autonomous_mode: bool,
    pub min_update_interval_us: u32,
    pub bounding_width_um: i32,
    pub bounding_height_um: i32,
    pub bounding_depth_um: i32,
    /// Frames the host completed since the device started.
    pub committed_frames: u32,
    /// Frames lost because the consumer was not reading fast enough.
    pub dropped_frames: u32,
    /// Batches left open when the next one started.
    pub partial_batches: u32,
    /// Reports refused as malformed.
    pub rejected_reports: u32,
    /// NTSTATUS of the last refusal.
    pub last_rejected_status: i32,
    /// Report ID of the last refusal.
    pub last_rejected_report_id: u32,
    /// Frames waiting to be read.
    pub pending_frames: u32,
}

impl DeviceInfo {
    /// The topology as a lamp count, for cross-checking `LampCount`.
    pub fn topology_lamp_count(&self) -> usize {
        self.topology.lamp_count()
    }
}

/// Fill one `ATK_VLAMP_DEVICE_INFO` buffer.
pub fn encode_device_info(info: &DeviceInfo) -> Vec<u8> {
    let mut out = vec![0u8; DEVICE_INFO_WIRE_BYTES];
    put_u32(&mut out, info_offset::SIZE, DEVICE_INFO_WIRE_BYTES as u32);
    put_u32(&mut out, info_offset::ABI, ABI_VERSION);
    put_u16(&mut out, info_offset::LAMP_COUNT, info.lamp_count);
    put_u16(
        &mut out,
        info_offset::TOPOLOGY_KIND,
        marker_for_topology(info.topology) as u16,
    );
    put_u16(&mut out, info_offset::ARRAY_KIND, info.array_kind);
    put_u16(
        &mut out,
        info_offset::AUTONOMOUS_MODE,
        bool_u16(info.autonomous_mode),
    );
    put_u32(
        &mut out,
        info_offset::MIN_UPDATE_INTERVAL_US,
        info.min_update_interval_us,
    );
    put_i32(
        &mut out,
        info_offset::BOUNDING_WIDTH_UM,
        info.bounding_width_um,
    );
    put_i32(
        &mut out,
        info_offset::BOUNDING_HEIGHT_UM,
        info.bounding_height_um,
    );
    put_i32(
        &mut out,
        info_offset::BOUNDING_DEPTH_UM,
        info.bounding_depth_um,
    );
    put_u32(
        &mut out,
        info_offset::COMMITTED_FRAMES,
        info.committed_frames,
    );
    put_u32(&mut out, info_offset::DROPPED_FRAMES, info.dropped_frames);
    put_u32(&mut out, info_offset::PARTIAL_BATCHES, info.partial_batches);
    put_u32(
        &mut out,
        info_offset::REJECTED_REPORTS,
        info.rejected_reports,
    );
    put_i32(
        &mut out,
        info_offset::LAST_REJECTED_STATUS,
        info.last_rejected_status,
    );
    put_u32(
        &mut out,
        info_offset::LAST_REJECTED_REPORT_ID,
        info.last_rejected_report_id,
    );
    put_u32(&mut out, info_offset::PENDING_FRAMES, info.pending_frames);
    out
}

/// Read an `ATK_VLAMP_DEVICE_INFO` buffer.
///
/// The length, the declared `Size` and the ABI version are all checked before
/// the first field is interpreted; a short or foreign buffer is an error, never
/// a panic and never a partially-filled struct.
pub fn decode_device_info(bytes: &[u8]) -> Result<DeviceInfo, DriverError> {
    let r = Reader::new(bytes, "ATK_VLAMP_DEVICE_INFO");
    r.size_at_least(DEVICE_INFO_WIRE_BYTES)?;
    r.check_abi()?;

    let autonomous_mode = match r.u16(info_offset::AUTONOMOUS_MODE)? {
        0 => false,
        1 => true,
        other => {
            return Err(DriverError::BadAutonomousMode {
                found: u32::from(other),
            })
        }
    };

    Ok(DeviceInfo {
        abi_version: r.u32(info_offset::ABI)?,
        lamp_count: r.u16(info_offset::LAMP_COUNT)?,
        topology: topology_for_marker(r.u16(info_offset::TOPOLOGY_KIND)? as u32)?,
        array_kind: r.u16(info_offset::ARRAY_KIND)?,
        autonomous_mode,
        min_update_interval_us: r.u32(info_offset::MIN_UPDATE_INTERVAL_US)?,
        bounding_width_um: r.i32(info_offset::BOUNDING_WIDTH_UM)?,
        bounding_height_um: r.i32(info_offset::BOUNDING_HEIGHT_UM)?,
        bounding_depth_um: r.i32(info_offset::BOUNDING_DEPTH_UM)?,
        committed_frames: r.u32(info_offset::COMMITTED_FRAMES)?,
        dropped_frames: r.u32(info_offset::DROPPED_FRAMES)?,
        partial_batches: r.u32(info_offset::PARTIAL_BATCHES)?,
        rejected_reports: r.u32(info_offset::REJECTED_REPORTS)?,
        last_rejected_status: r.i32(info_offset::LAST_REJECTED_STATUS)?,
        last_rejected_report_id: r.u32(info_offset::LAST_REJECTED_REPORT_ID)?,
        pending_frames: r.u32(info_offset::PENDING_FRAMES)?,
    })
}

// ---------------------------------------------------------------------------
// ATK_VLAMP_FRAME -- IOCTL_ATK_VLAMP_GET_FRAME
// ---------------------------------------------------------------------------

/// The bytes of `ATK_VLAMP_FRAME` that carry data: 48-byte header plus the
/// full 126-lamp colour box (426 bytes).
pub const FRAME_WIRE_BYTES: usize = 48 + MAX_LAMPS * 3;

/// `sizeof(ATK_VLAMP_FRAME)` as MSVC lays it out on x64: 426 used bytes, then
/// 6 bytes of tail padding to reach the 8-byte alignment of the `u64`.
///
/// Allocate output buffers at this size. It is correct whether or not the driver
/// agrees about the tail: the driver only checks that the buffer is at least as
/// large as *its* `sizeof`, and the decoder only needs 426.
pub const FRAME_ALLOCATED_BYTES: usize = 432;

// The allocation has to cover the bytes the decoder reads. Checked at compile
// time because it is a property of two constants, not of a run.
const _: () = assert!(FRAME_ALLOCATED_BYTES >= FRAME_WIRE_BYTES);

mod frame_offset {
    pub const SIZE: usize = 0;
    pub const ABI: usize = 4;
    pub const DEVICE_EPOCH: usize = 8;
    pub const FRAME_SEQUENCE: usize = 12;
    pub const STATE_SEQUENCE: usize = 16;
    pub const TOPOLOGY_VERSION: usize = 20;
    pub const FLAGS: usize = 24;
    pub const LAMP_COUNT: usize = 28;
    pub const AUTONOMOUS_MODE: usize = 30;
    pub const CONTROL_STATE: usize = 32;
    pub const FRAME_VALID: usize = 34;
    pub const RESERVED: usize = 35;
    /// 36..40 is the gap the C compiler inserts before the 8-byte timestamp.
    pub const TIMESTAMP_100NS: usize = 40;
    pub const COLOURS: usize = 48;
}

/// One frame snapshot, as the driver hands it over.
///
/// The invariant that matters is that the colour count is one of the two
/// topologies and equals `LampCount`: a frame with 64 colours in it cannot be
/// mapped to a board, so it is refused where it is built rather than where it is
/// drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverFrame {
    /// Monotonic per device instance, starts at 1.
    pub device_epoch: u32,
    /// Monotonic per commit, assigned by the driver, starts at 1 (0 if `!frame_valid`).
    pub frame_sequence: u32,
    /// Monotonic, starts at 1, increments on state/control/commit changes.
    pub state_sequence: u32,
    /// Topology version (1 for a fixed-topology instance).
    pub topology_version: u32,
    /// Control state (0 = host-driven, 1 = autonomous).
    pub control_state: u16,
    /// False until the first frame is committed, true thereafter.
    pub frame_valid: bool,
    /// `KeQueryInterruptTime()` at commit, in 100 ns units (0 if `!frame_valid`).
    pub timestamp_100ns: u64,
    /// The host had `AutonomousMode` on when the frame was committed.
    pub autonomous_mode: bool,
    pub flags: FrameFlags,
    /// `R,G,B` per logical lamp, lamp 0 first. 63 or 126 entries.
    colors: Vec<[u8; 3]>,
}

impl DriverFrame {
    /// Build a frame with default ABI v2 metadata (`device_epoch = 1`,
    /// `topology_version = 1`, `frame_valid = frame_sequence > 0`), refusing a
    /// colour count that is not one of the two topologies.
    pub fn new(
        frame_sequence: u32,
        timestamp_100ns: u64,
        autonomous_mode: bool,
        flags: FrameFlags,
        colors: Vec<[u8; 3]>,
    ) -> Result<Self, DriverError> {
        Self::with_metadata(
            1,
            frame_sequence,
            frame_sequence.max(1),
            1,
            bool_u16(autonomous_mode),
            frame_sequence > 0,
            timestamp_100ns,
            autonomous_mode,
            flags,
            colors,
        )
    }

    /// Build a frame with explicit ABI v2 metadata.
    #[allow(clippy::too_many_arguments)]
    pub fn with_metadata(
        device_epoch: u32,
        frame_sequence: u32,
        state_sequence: u32,
        topology_version: u32,
        control_state: u16,
        frame_valid: bool,
        timestamp_100ns: u64,
        autonomous_mode: bool,
        flags: FrameFlags,
        colors: Vec<[u8; 3]>,
    ) -> Result<Self, DriverError> {
        let found = as_u16(colors.len()).unwrap_or(u16::MAX);
        if topology_for_lamp_count(found).is_none() {
            return Err(DriverError::BadLampCount { found });
        }
        Ok(Self {
            device_epoch,
            frame_sequence,
            state_sequence,
            topology_version,
            control_state,
            frame_valid,
            timestamp_100ns,
            autonomous_mode,
            flags,
            colors,
        })
    }

    /// Build a frame for one topology, refusing a colour count that disagrees
    /// with it.
    ///
    /// This is the "one colour per lamp" rule: without it a 63-colour frame
    /// could be drawn onto a 126-LED board, and every key would take its
    /// neighbour's colour.
    pub fn with_topology(
        topology: TopologyKind,
        frame_sequence: u32,
        timestamp_100ns: u64,
        autonomous_mode: bool,
        flags: FrameFlags,
        colors: Vec<[u8; 3]>,
    ) -> Result<Self, DriverError> {
        if colors.len() != topology.lamp_count() {
            return Err(DriverError::ColourCountMismatch {
                found: colors.len(),
                expected: topology.lamp_count(),
            });
        }
        Self::new(
            frame_sequence,
            timestamp_100ns,
            autonomous_mode,
            flags,
            colors,
        )
    }

    /// How many logical lamps this frame describes.
    pub fn lamp_count(&self) -> u16 {
        as_u16(self.colors.len()).unwrap_or(u16::MAX)
    }

    /// The topology this frame's lamp count corresponds to.
    pub fn topology(&self) -> Option<TopologyKind> {
        topology_for_lamp_count(self.lamp_count())
    }

    pub fn colors(&self) -> &[[u8; 3]] {
        &self.colors
    }

    /// True when the driver closed a batch to produce this frame. Every frame out
    /// of the ring has this set; it is carried because a frame fetched by some
    /// future path may not.
    pub fn is_complete(&self) -> bool {
        self.flags.contains(FrameFlags::COMPLETE)
    }
}

fn as_u16(value: usize) -> Option<u16> {
    u16::try_from(value).ok()
}

/// Fill one `ATK_VLAMP_FRAME` buffer.
///
/// The colour box is always 378 bytes; lamps past `lamp_count` are written as
/// zero, which is what the driver produces (`RtlZeroMemory` on the frame, then
/// `LampCount * 3` bytes copied in).
pub fn encode_frame(frame: &DriverFrame) -> Vec<u8> {
    let mut out = vec![0u8; FRAME_WIRE_BYTES];
    put_u32(&mut out, frame_offset::SIZE, FRAME_WIRE_BYTES as u32);
    put_u32(&mut out, frame_offset::ABI, ABI_VERSION);
    put_u32(&mut out, frame_offset::DEVICE_EPOCH, frame.device_epoch);
    put_u32(&mut out, frame_offset::FRAME_SEQUENCE, frame.frame_sequence);
    put_u32(&mut out, frame_offset::STATE_SEQUENCE, frame.state_sequence);
    put_u32(
        &mut out,
        frame_offset::TOPOLOGY_VERSION,
        frame.topology_version,
    );
    put_u32(&mut out, frame_offset::FLAGS, frame.flags.bits());
    put_u16(&mut out, frame_offset::LAMP_COUNT, frame.lamp_count());
    put_u16(
        &mut out,
        frame_offset::AUTONOMOUS_MODE,
        bool_u16(frame.autonomous_mode),
    );
    put_u16(&mut out, frame_offset::CONTROL_STATE, frame.control_state);
    put_u8(
        &mut out,
        frame_offset::FRAME_VALID,
        u8::from(frame.frame_valid),
    );
    put_u8(&mut out, frame_offset::RESERVED, 0);
    // 36..40 stays zero: that is the alignment gap, and the driver zeroes it too.
    put_u64(
        &mut out,
        frame_offset::TIMESTAMP_100NS,
        frame.timestamp_100ns,
    );

    for (index, color) in frame.colors().iter().enumerate() {
        let at = frame_offset::COLOURS + index * 3;
        if let Some(slot) = out.get_mut(at..at + 3) {
            slot.copy_from_slice(color);
        }
    }
    out
}

/// Read an `ATK_VLAMP_FRAME` buffer.
///
/// Accepts 426 bytes or more; anything past the colour box is the driver's tail
/// padding and is ignored. `LampCount` must be a topology, and exactly that many
/// colours are read -- the rest of the box belongs to a bigger topology and is
/// not part of this frame.
pub fn decode_frame(bytes: &[u8]) -> Result<DriverFrame, DriverError> {
    let r = Reader::new(bytes, "ATK_VLAMP_FRAME");
    r.size_at_least(FRAME_WIRE_BYTES)?;
    r.check_abi()?;

    let lamp_count = r.u16(frame_offset::LAMP_COUNT)?;
    let topology = topology_for_lamp_count(lamp_count)
        .ok_or(DriverError::BadLampCount { found: lamp_count })?;

    let autonomous_mode = match r.u16(frame_offset::AUTONOMOUS_MODE)? {
        0 => false,
        1 => true,
        other => {
            return Err(DriverError::BadAutonomousMode {
                found: u32::from(other),
            })
        }
    };

    let frame_valid = match r.u8(frame_offset::FRAME_VALID)? {
        0 => false,
        1 => true,
        other => {
            return Err(DriverError::Os(format!(
                "invalid FrameValid value {other} in ATK_VLAMP_FRAME"
            )))
        }
    };

    let mut colors = Vec::with_capacity(topology.lamp_count());
    for index in 0..topology.lamp_count() {
        let at = frame_offset::COLOURS + index * 3;
        let rgb = r.slice(at, 3)?;
        colors.push([rgb[0], rgb[1], rgb[2]]);
    }

    Ok(DriverFrame {
        device_epoch: r.u32(frame_offset::DEVICE_EPOCH)?,
        frame_sequence: r.u32(frame_offset::FRAME_SEQUENCE)?,
        state_sequence: r.u32(frame_offset::STATE_SEQUENCE)?,
        topology_version: r.u32(frame_offset::TOPOLOGY_VERSION)?,
        control_state: r.u16(frame_offset::CONTROL_STATE)?,
        frame_valid,
        timestamp_100ns: r.u64(frame_offset::TIMESTAMP_100NS)?,
        autonomous_mode,
        flags: FrameFlags::from_bits(r.u32(frame_offset::FLAGS)?),
        colors,
    })
}

// ---------------------------------------------------------------------------
// ATK_VLAMP_VHF_DIAGNOSTICS -- independent of the frame sequence and ABI header
// ---------------------------------------------------------------------------

pub const VHF_DIAGNOSTICS_BYTES: usize = 40;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VhfDiagnostics {
    pub sequence: u32,
    pub get_feature: u32,
    pub set_feature: u32,
    pub write_report: u32,
    pub last_report_id: u32,
    pub last_len: u32,
    pub last_completion: i32,
    pub vhf_return: i32,
    pub last_stage: u32,
}

/// The driver samples these fields without FrameLock. A sequence increase alone
/// can be a read, and the last report can change again after releasing control.
pub fn decode_vhf_diagnostics(bytes: &[u8]) -> Result<VhfDiagnostics, DriverError> {
    let r = Reader::new(bytes, "ATK_VLAMP_VHF_DIAGNOSTICS");
    r.slice(0, VHF_DIAGNOSTICS_BYTES)?;
    r.size_exactly(VHF_DIAGNOSTICS_BYTES)?;
    Ok(VhfDiagnostics {
        sequence: r.u32(4)?,
        get_feature: r.u32(8)?,
        set_feature: r.u32(12)?,
        write_report: r.u32(16)?,
        last_report_id: r.u32(20)?,
        last_len: r.u32(24)?,
        last_completion: r.i32(28)?,
        vhf_return: r.i32(32)?,
        last_stage: r.u32(36)?,
    })
}

// ---------------------------------------------------------------------------
// ATK_VLAMP_STATE -- IOCTL_ATK_VLAMP_GET_STATE
// ---------------------------------------------------------------------------

/// `sizeof(ATK_VLAMP_STATE)`.
pub const STATE_WIRE_BYTES: usize = 48;

mod state_offset {
    pub const SIZE: usize = 0;
    pub const ABI: usize = 4;
    pub const COMMITTED_FRAMES: usize = 8;
    pub const DROPPED_FRAMES: usize = 12;
    pub const PARTIAL_BATCHES: usize = 16;
    pub const REJECTED_REPORTS: usize = 20;
    pub const PENDING_FRAMES: usize = 24;
    pub const QUEUE_CAPACITY: usize = 28;
    pub const LAST_REJECTED_STATUS: usize = 32;
    pub const LAST_REJECTED_REPORT_ID: usize = 36;
    pub const LAMP_COUNT: usize = 40;
    pub const AUTONOMOUS_MODE: usize = 42;
    pub const RESERVED: usize = 44;
    pub const DESCRIPTOR_LENGTH: usize = 46;
}

/// The counters, without consuming a frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverState {
    pub abi_version: u32,
    pub committed_frames: u32,
    pub dropped_frames: u32,
    pub partial_batches: u32,
    pub rejected_reports: u32,
    pub pending_frames: u32,
    /// `ATK_VLAMP_RING_SLOTS`; 8 on this device.
    pub queue_capacity: u32,
    pub last_rejected_status: i32,
    pub last_rejected_report_id: u32,
    pub lamp_count: u16,
    pub autonomous_mode: bool,
    pub descriptor_length: u16,
}

/// Fill one `ATK_VLAMP_STATE` buffer.
pub fn encode_state(state: &DriverState) -> Vec<u8> {
    let mut out = vec![0u8; STATE_WIRE_BYTES];
    put_u32(&mut out, state_offset::SIZE, STATE_WIRE_BYTES as u32);
    put_u32(&mut out, state_offset::ABI, ABI_VERSION);
    put_u32(
        &mut out,
        state_offset::COMMITTED_FRAMES,
        state.committed_frames,
    );
    put_u32(&mut out, state_offset::DROPPED_FRAMES, state.dropped_frames);
    put_u32(
        &mut out,
        state_offset::PARTIAL_BATCHES,
        state.partial_batches,
    );
    put_u32(
        &mut out,
        state_offset::REJECTED_REPORTS,
        state.rejected_reports,
    );
    put_u32(&mut out, state_offset::PENDING_FRAMES, state.pending_frames);
    put_u32(&mut out, state_offset::QUEUE_CAPACITY, state.queue_capacity);
    put_i32(
        &mut out,
        state_offset::LAST_REJECTED_STATUS,
        state.last_rejected_status,
    );
    put_u32(
        &mut out,
        state_offset::LAST_REJECTED_REPORT_ID,
        state.last_rejected_report_id,
    );
    put_u16(&mut out, state_offset::LAMP_COUNT, state.lamp_count);
    put_u16(
        &mut out,
        state_offset::AUTONOMOUS_MODE,
        bool_u16(state.autonomous_mode),
    );
    put_u16(&mut out, state_offset::RESERVED, 0);
    put_u16(
        &mut out,
        state_offset::DESCRIPTOR_LENGTH,
        state.descriptor_length,
    );
    out
}

/// Read an `ATK_VLAMP_STATE` buffer.
pub fn decode_state(bytes: &[u8]) -> Result<DriverState, DriverError> {
    let r = Reader::new(bytes, "ATK_VLAMP_STATE");
    r.size_at_least(STATE_WIRE_BYTES)?;
    r.check_abi()?;

    let autonomous_mode = match r.u16(state_offset::AUTONOMOUS_MODE)? {
        0 => false,
        1 => true,
        other => {
            return Err(DriverError::BadAutonomousMode {
                found: u32::from(other),
            })
        }
    };

    Ok(DriverState {
        abi_version: r.u32(state_offset::ABI)?,
        committed_frames: r.u32(state_offset::COMMITTED_FRAMES)?,
        dropped_frames: r.u32(state_offset::DROPPED_FRAMES)?,
        partial_batches: r.u32(state_offset::PARTIAL_BATCHES)?,
        rejected_reports: r.u32(state_offset::REJECTED_REPORTS)?,
        pending_frames: r.u32(state_offset::PENDING_FRAMES)?,
        queue_capacity: r.u32(state_offset::QUEUE_CAPACITY)?,
        last_rejected_status: r.i32(state_offset::LAST_REJECTED_STATUS)?,
        last_rejected_report_id: r.u32(state_offset::LAST_REJECTED_REPORT_ID)?,
        lamp_count: r.u16(state_offset::LAMP_COUNT)?,
        autonomous_mode,
        descriptor_length: r.u16(state_offset::DESCRIPTOR_LENGTH)?,
    })
}

// ---------------------------------------------------------------------------
// ATK_VLAMP_SET_AUTONOMOUS / ATK_VLAMP_SET_TOPOLOGY
// ---------------------------------------------------------------------------

/// `sizeof(ATK_VLAMP_SET_AUTONOMOUS)`.
pub const SET_AUTONOMOUS_WIRE_BYTES: usize = 8;

/// `sizeof(ATK_VLAMP_SET_TOPOLOGY)`.
pub const SET_TOPOLOGY_WIRE_BYTES: usize = 8;

/// `IOCTL_ATK_VLAMP_SET_AUTONOMOUS` input buffer.
pub fn encode_set_autonomous(enabled: bool) -> Vec<u8> {
    let mut out = vec![0u8; SET_AUTONOMOUS_WIRE_BYTES];
    put_u32(&mut out, 0, SET_AUTONOMOUS_WIRE_BYTES as u32);
    put_u32(&mut out, 4, bool_u32(enabled));
    out
}

/// Read an `ATK_VLAMP_SET_AUTONOMOUS` input buffer.
///
/// `Size` must be exactly 8 -- the driver answers `STATUS_REVISION_MISMATCH`
/// otherwise -- and the mode must be 0 or 1.
pub fn decode_set_autonomous(bytes: &[u8]) -> Result<bool, DriverError> {
    let r = Reader::new(bytes, "ATK_VLAMP_SET_AUTONOMOUS");
    if bytes.len() < SET_AUTONOMOUS_WIRE_BYTES {
        return Err(r.truncated(SET_AUTONOMOUS_WIRE_BYTES));
    }
    r.size_exactly(SET_AUTONOMOUS_WIRE_BYTES)?;
    match r.u32(4)? {
        0 => Ok(false),
        1 => Ok(true),
        other => Err(DriverError::BadAutonomousMode { found: other }),
    }
}

/// `IOCTL_ATK_VLAMP_SET_TOPOLOGY` input buffer.
pub fn encode_set_topology(topology: TopologyKind) -> Vec<u8> {
    let mut out = vec![0u8; SET_TOPOLOGY_WIRE_BYTES];
    put_u32(&mut out, 0, SET_TOPOLOGY_WIRE_BYTES as u32);
    put_u32(&mut out, 4, marker_for_topology(topology));
    out
}

/// Read an `ATK_VLAMP_SET_TOPOLOGY` input buffer.
///
/// The value only ever selects a topology of 63 or 126 lamps; every other number
/// is refused with [`DriverError::BadTopology`].
pub fn decode_set_topology(bytes: &[u8]) -> Result<TopologyKind, DriverError> {
    let r = Reader::new(bytes, "ATK_VLAMP_SET_TOPOLOGY");
    if bytes.len() < SET_TOPOLOGY_WIRE_BYTES {
        return Err(r.truncated(SET_TOPOLOGY_WIRE_BYTES));
    }
    r.size_exactly(SET_TOPOLOGY_WIRE_BYTES)?;
    topology_for_marker(r.u32(4)?)
}

// ---------------------------------------------------------------------------
// report descriptor -- IOCTL_ATK_VLAMP_GET_DESCRIPTOR
// ---------------------------------------------------------------------------

/// The raw HID report descriptor bytes, with no header of any kind: that IOCTL
/// is a plain byte copy, so the only thing to check is the length.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReportDescriptor {
    bytes: Vec<u8>,
}

impl ReportDescriptor {
    /// Wrap descriptor bytes, refusing anything longer than a buffered IOCTL will
    /// carry.
    pub fn new(bytes: impl Into<Vec<u8>>) -> Result<Self, DriverError> {
        let bytes = bytes.into();
        if bytes.len() > DESCRIPTOR_MAX_BYTES {
            return Err(DriverError::DescriptorTooLong {
                found: bytes.len(),
                limit: DESCRIPTOR_MAX_BYTES,
            });
        }
        Ok(Self { bytes })
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
}

/// The bytes to hand back for `IOCTL_ATK_VLAMP_GET_DESCRIPTOR`.
pub fn encode_descriptor(descriptor: &ReportDescriptor) -> Vec<u8> {
    descriptor.as_bytes().to_vec()
}

/// Read an `IOCTL_ATK_VLAMP_GET_DESCRIPTOR` output buffer.
///
/// An empty descriptor is legal -- it is what a device whose descriptor was never
/// built reports, and `ATK_VLAMP_STATE.DescriptorLength` says so -- so only the
/// upper bound is enforced.
pub fn decode_descriptor(bytes: &[u8]) -> Result<ReportDescriptor, DriverError> {
    ReportDescriptor::new(bytes)
}

// ---------------------------------------------------------------------------
// the mock driver
// ---------------------------------------------------------------------------

/// Counters, kept wider than the wire fields so a long run cannot wrap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DriverCounters {
    /// Frames committed into the ring; matches `ATK_VLAMP_STATE::CommittedFrames`.
    pub frames_pushed: u64,
    /// Frames handed out by `GET_FRAME`.
    pub frames_taken: u64,
    /// Frames destroyed because the ring was full: the producer never waits.
    pub dropped_frames: u64,
}

/// One queued frame.
#[derive(Debug, Clone, PartialEq, Eq)]
struct QueuedFrame {
    device_epoch: u32,
    frame_sequence: u32,
    state_sequence: u32,
    topology_version: u32,
    control_state: u16,
    flags: FrameFlags,
    timestamp_100ns: u64,
    autonomous_mode: bool,
    colors: Vec<[u8; 3]>,
}

impl QueuedFrame {
    fn to_frame(&self) -> DriverFrame {
        DriverFrame {
            device_epoch: self.device_epoch,
            frame_sequence: self.frame_sequence,
            state_sequence: self.state_sequence,
            topology_version: self.topology_version,
            control_state: self.control_state,
            frame_valid: true,
            timestamp_100ns: self.timestamp_100ns,
            autonomous_mode: self.autonomous_mode,
            flags: self.flags,
            colors: self.colors.clone(),
        }
    }
}

/// An in-memory driver with the same observable behaviour as the kernel one.
///
/// Every method is one IOCTL and speaks bytes, exactly as `DeviceIoControl` does:
/// the output methods return the buffer the driver would have filled, and the
/// input methods take the buffer the caller would have sent. That is deliberate
/// -- it means [`MockDriverClient`] runs the same encoders and decoders the
/// Windows client will, instead of a shortcut through structs that could stay
/// green while the wire format is wrong.
///
/// The behaviours that matter, and are reproduced here:
///
/// * a bounded ring of [`RING_SLOTS`] frames that overwrites the oldest and
///   counts the loss (`AtkVlampPushFrameLocked`);
/// * `GET_FRAME` returns a non-destructive snapshot of the latest committed
///   frame (`frame_valid = false` before the first commit, `true` after);
/// * `SET_AUTONOMOUS` and `SET_TOPOLOGY` return [`DriverError::NotSupported`].
#[derive(Debug, Clone)]
pub struct MockDriverServer {
    topology: TopologyKind,
    /// Cached so the geometry reported on every `GET_INFO` is built once.
    geometry: Topology,
    descriptor: Vec<u8>,
    autonomous_mode: bool,
    device_epoch: u32,
    state_sequence: u32,
    topology_version: u32,
    control_state: u16,
    latest_frame: Option<QueuedFrame>,
    ring: VecDeque<QueuedFrame>,
    next_sequence: u32,
    counters: DriverCounters,
    partial_batches: u64,
    rejected_reports: u64,
    last_rejected_status: i32,
    last_rejected_report_id: u32,
}

impl MockDriverServer {
    /// A driver in its initial state: the given topology, no frames, autonomous
    /// mode off.
    pub fn new(topology: TopologyKind) -> Self {
        let geometry = Topology::for_kind(topology);
        // The descriptor is the one VHF would hand the HID stack, from the same
        // builder, so its length is the length the driver reports.
        let descriptor = lamparray::DescriptorBuilder::new(&geometry).build();
        Self {
            topology,
            geometry,
            descriptor,
            autonomous_mode: false,
            device_epoch: 1,
            state_sequence: 1,
            topology_version: 1,
            control_state: 0,
            latest_frame: None,
            ring: VecDeque::with_capacity(RING_SLOTS),
            next_sequence: 1,
            counters: DriverCounters::default(),
            partial_batches: 0,
            rejected_reports: 0,
            last_rejected_status: 0,
            last_rejected_report_id: 0,
        }
    }

    /// `IOCTL_ATK_VLAMP_GET_INFO` output buffer.
    pub fn get_info(&self) -> Vec<u8> {
        let info = DeviceInfo {
            abi_version: ABI_VERSION,
            lamp_count: saturating_u16(self.geometry.lamp_count()),
            topology: self.topology,
            array_kind: u16::from(self.geometry.array_kind),
            autonomous_mode: self.autonomous_mode,
            min_update_interval_us: self.geometry.min_update_interval_us,
            bounding_width_um: self.geometry.width,
            bounding_height_um: self.geometry.height,
            bounding_depth_um: self.geometry.depth,
            committed_frames: saturating_u32(self.counters.frames_pushed),
            dropped_frames: saturating_u32(self.counters.dropped_frames),
            partial_batches: saturating_u32(self.partial_batches),
            rejected_reports: saturating_u32(self.rejected_reports),
            last_rejected_status: self.last_rejected_status,
            last_rejected_report_id: self.last_rejected_report_id,
            pending_frames: saturating_u32(self.ring.len() as u64),
        };
        encode_device_info(&info)
    }

    /// `IOCTL_ATK_VLAMP_GET_STATE` output buffer. Does not consume a frame.
    pub fn get_state(&self) -> Vec<u8> {
        let state = DriverState {
            abi_version: ABI_VERSION,
            committed_frames: saturating_u32(self.counters.frames_pushed),
            dropped_frames: saturating_u32(self.counters.dropped_frames),
            partial_batches: saturating_u32(self.partial_batches),
            rejected_reports: saturating_u32(self.rejected_reports),
            pending_frames: saturating_u32(self.ring.len() as u64),
            queue_capacity: RING_SLOTS as u32,
            last_rejected_status: self.last_rejected_status,
            last_rejected_report_id: self.last_rejected_report_id,
            lamp_count: saturating_u16(self.geometry.lamp_count()),
            autonomous_mode: self.autonomous_mode,
            descriptor_length: saturating_u16(self.descriptor.len()),
        };
        encode_state(&state)
    }

    /// `IOCTL_ATK_VLAMP_GET_FRAME`: non-destructive snapshot of the latest
    /// committed frame (`frame_valid = false` before the first commit).
    pub fn get_frame(&mut self) -> Result<Vec<u8>, DriverError> {
        let frame = match &self.latest_frame {
            Some(latest) => {
                self.counters.frames_taken += 1;
                latest.to_frame()
            }
            None => DriverFrame {
                device_epoch: self.device_epoch,
                frame_sequence: 0,
                state_sequence: self.state_sequence,
                topology_version: self.topology_version,
                control_state: self.control_state,
                frame_valid: false,
                timestamp_100ns: 0,
                autonomous_mode: self.autonomous_mode,
                flags: FrameFlags::default(),
                colors: vec![[0u8; 3]; self.geometry.lamp_count()],
            },
        };
        Ok(encode_frame(&frame))
    }

    /// `IOCTL_ATK_VLAMP_GET_DESCRIPTOR`: the raw descriptor bytes.
    pub fn get_descriptor(&self) -> Vec<u8> {
        self.descriptor.clone()
    }

    /// `IOCTL_ATK_VLAMP_SET_AUTONOMOUS` -- deprecated in ABI v2 (`STATUS_NOT_SUPPORTED`).
    pub fn set_autonomous(&mut self, _input: &[u8]) -> Result<(), DriverError> {
        Err(DriverError::NotSupported {
            what: "IOCTL_ATK_VLAMP_SET_AUTONOMOUS",
        })
    }

    /// `IOCTL_ATK_VLAMP_SET_TOPOLOGY` -- deprecated in ABI v2 (`STATUS_NOT_SUPPORTED`).
    pub fn set_topology(&mut self, _input: &[u8]) -> Result<(), DriverError> {
        Err(DriverError::NotSupported {
            what: "IOCTL_ATK_VLAMP_SET_TOPOLOGY",
        })
    }

    /// Simulate a HID `LampArrayControl` output report changing `AutonomousMode`.
    pub fn set_autonomous_via_hid(&mut self, enabled: bool) {
        self.autonomous_mode = enabled;
        self.control_state = bool_u16(enabled);
        self.state_sequence = self.state_sequence.wrapping_add(1);
    }

    /// Commit a frame, the way the HID thread does when a report closes a batch.
    ///
    /// `COMPLETE` is added here because a committed frame always has it, and
    /// `AUTONOMOUS` follows the device's current mode; neither is the caller's to
    /// set. Returns the sequence number the driver assigned.
    pub fn commit(
        &mut self,
        colors: &[[u8; 3]],
        flags: FrameFlags,
        timestamp_100ns: u64,
    ) -> Result<u32, DriverError> {
        let expected = self.geometry.lamp_count();
        if colors.len() != expected {
            return Err(DriverError::ColourCountMismatch {
                found: colors.len(),
                expected,
            });
        }

        if self.ring.len() == RING_SLOTS {
            self.ring.pop_front();
            self.counters.dropped_frames += 1;
        }

        let sequence = self.next_sequence;
        self.next_sequence = self.next_sequence.wrapping_add(1);
        self.state_sequence = self.state_sequence.wrapping_add(1);

        let mut flags = flags | FrameFlags::COMPLETE;
        if self.autonomous_mode {
            flags |= FrameFlags::AUTONOMOUS;
        }

        let entry = QueuedFrame {
            device_epoch: self.device_epoch,
            frame_sequence: sequence,
            state_sequence: self.state_sequence,
            topology_version: self.topology_version,
            control_state: self.control_state,
            flags,
            timestamp_100ns,
            autonomous_mode: self.autonomous_mode,
            colors: colors.to_vec(),
        };
        self.latest_frame = Some(entry.clone());
        self.ring.push_back(entry);
        self.counters.frames_pushed += 1;
        Ok(sequence)
    }

    /// Record a batch that was left open (the host never set the complete flag).
    /// The mock has no HID input path, so nothing calls this on its own.
    pub fn note_partial_batch(&mut self) {
        self.partial_batches += 1;
    }

    /// Record a report the device would have refused. The mock has no HID input
    /// path, so nothing calls this on its own; it exists so a test or a tool can
    /// reproduce the counters `GET_STATE` reports.
    pub fn note_rejected_report(&mut self, status: i32, report_id: u32) {
        self.rejected_reports += 1;
        self.last_rejected_status = status;
        self.last_rejected_report_id = report_id;
    }

    /// Replace the descriptor answered by `GET_DESCRIPTOR`.
    pub fn set_descriptor(&mut self, bytes: impl Into<Vec<u8>>) -> Result<(), DriverError> {
        self.descriptor = ReportDescriptor::new(bytes)?.bytes;
        Ok(())
    }

    pub fn topology(&self) -> TopologyKind {
        self.topology
    }

    pub fn autonomous_mode(&self) -> bool {
        self.autonomous_mode
    }

    pub fn pending_frames(&self) -> usize {
        self.ring.len()
    }

    pub fn counters(&self) -> DriverCounters {
        self.counters
    }
}

impl Default for MockDriverServer {
    fn default() -> Self {
        Self::new(TopologyKind::Keyboard63)
    }
}

fn saturating_u32(value: u64) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

fn saturating_u16(value: usize) -> u16 {
    u16::try_from(value).unwrap_or(u16::MAX)
}

// ---------------------------------------------------------------------------
// the client contract
// ---------------------------------------------------------------------------

/// The six IOCTLs, as calls.
///
/// `&mut self` throughout: the Windows implementation owns a `HANDLE`, and the
/// mock owns mutable state. `&self` would force interior mutability on one of
/// them for no benefit.
pub trait DriverClient: Send {
    /// `IOCTL_ATK_VLAMP_GET_INFO`.
    fn info(&mut self) -> Result<DeviceInfo, DriverError>;
    /// `IOCTL_ATK_VLAMP_GET_FRAME`. `NotFound` means "nothing new", not an error.
    fn next_frame(&mut self) -> Result<DriverFrame, DriverError>;
    /// `IOCTL_ATK_VLAMP_GET_STATE`.
    fn state(&mut self) -> Result<DriverState, DriverError>;
    /// `IOCTL_ATK_VLAMP_SET_AUTONOMOUS`.
    fn set_autonomous(&mut self, enabled: bool) -> Result<(), DriverError>;
    /// `IOCTL_ATK_VLAMP_SET_TOPOLOGY`.
    fn set_topology(&mut self, topology: TopologyKind) -> Result<(), DriverError>;
    /// `IOCTL_ATK_VLAMP_GET_DESCRIPTOR`.
    fn descriptor(&mut self) -> Result<ReportDescriptor, DriverError>;
}

/// A client in front of [`MockDriverServer`], crossing the byte interface on
/// every call.
#[derive(Debug, Clone)]
pub struct MockDriverClient {
    server: MockDriverServer,
}

impl MockDriverClient {
    pub fn new(topology: TopologyKind) -> Self {
        Self {
            server: MockDriverServer::new(topology),
        }
    }

    /// The server behind the client, for driving frames in a test or a demo.
    pub fn server(&self) -> &MockDriverServer {
        &self.server
    }

    pub fn server_mut(&mut self) -> &mut MockDriverServer {
        &mut self.server
    }
}

impl Default for MockDriverClient {
    fn default() -> Self {
        Self::new(TopologyKind::Keyboard63)
    }
}

impl DriverClient for MockDriverClient {
    fn info(&mut self) -> Result<DeviceInfo, DriverError> {
        decode_device_info(&self.server.get_info())
    }

    fn next_frame(&mut self) -> Result<DriverFrame, DriverError> {
        decode_frame(&self.server.get_frame()?)
    }

    fn state(&mut self) -> Result<DriverState, DriverError> {
        decode_state(&self.server.get_state())
    }

    fn set_autonomous(&mut self, enabled: bool) -> Result<(), DriverError> {
        self.server.set_autonomous(&encode_set_autonomous(enabled))
    }

    fn set_topology(&mut self, topology: TopologyKind) -> Result<(), DriverError> {
        self.server.set_topology(&encode_set_topology(topology))
    }

    fn descriptor(&mut self) -> Result<ReportDescriptor, DriverError> {
        decode_descriptor(&self.server.get_descriptor())
    }
}

/// The client for a machine where the driver is not installed.
///
/// Every call fails with [`DriverError::NotInstalled`], and the reason is kept so
/// the UI can say *why* instead of showing an empty state -- the same principle
/// as `WriteGate::blocking_reason`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnavailableDriverClient {
    reason: String,
}

impl UnavailableDriverClient {
    pub fn new() -> Self {
        Self {
            reason: "the virtual LampArray driver is not installed".into(),
        }
    }

    /// Not installed, with a more specific explanation.
    pub fn with_reason(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }

    pub fn reason(&self) -> &str {
        &self.reason
    }

    fn fail<T>(&self) -> Result<T, DriverError> {
        Err(DriverError::NotInstalled)
    }
}

impl Default for UnavailableDriverClient {
    fn default() -> Self {
        Self::new()
    }
}

impl DriverClient for UnavailableDriverClient {
    fn info(&mut self) -> Result<DeviceInfo, DriverError> {
        self.fail()
    }

    fn next_frame(&mut self) -> Result<DriverFrame, DriverError> {
        self.fail()
    }

    fn state(&mut self) -> Result<DriverState, DriverError> {
        self.fail()
    }

    fn set_autonomous(&mut self, _enabled: bool) -> Result<(), DriverError> {
        self.fail()
    }

    fn set_topology(&mut self, _topology: TopologyKind) -> Result<(), DriverError> {
        self.fail()
    }

    fn descriptor(&mut self) -> Result<ReportDescriptor, DriverError> {
        self.fail()
    }
}

// ---------------------------------------------------------------------------
// logical lamps -> physical LEDs
// ---------------------------------------------------------------------------

/// Maps a driver frame onto the packed physical frame the rest of the bridge
/// uses.
///
/// The driver reports *logical* lamps: 63 of them when the host draws one colour
/// per key, 126 when it addresses both LEDs of every key. The renderer, the
/// capture path and the device model all speak *physical* LEDs, 126 of them, so
/// exactly one mapping has to exist and it is this one.
///
/// The mapping itself is [`FrameLayout::physical_index`] and nothing else: key
/// `k`, plane `p` is physical LED `k * planes + p`. For this board `planes` is 2,
/// so key 0 owns LEDs 0 and 1, key 1 owns 2 and 3, and a 126-lamp frame is
/// already in that order. Re-deriving the arithmetic here is how the two orders
/// would drift apart later.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LampArraySource {
    layout: FrameLayout,
}

impl LampArraySource {
    /// Take a layout, refusing one that cannot describe this board.
    ///
    /// The physical frame is `planes * leds_per_plane` colours; a layout whose
    /// product is empty or bigger than [`MAX_LAMPS`] would write past the frame,
    /// so it is refused here rather than clamped.
    pub fn new(layout: FrameLayout) -> Result<Self, DriverError> {
        let unsupported = DriverError::UnsupportedLayout {
            planes: layout.planes,
            leds_per_plane: layout.leds_per_plane,
        };
        if layout.planes == 0 || layout.leds_per_plane == 0 {
            return Err(unsupported);
        }
        if layout.planes * layout.leds_per_plane > MAX_LAMPS {
            return Err(unsupported);
        }
        Ok(Self { layout })
    }

    /// The layout of the dual-LED board: two planes of 63, taken from the
    /// topology rather than from literals.
    pub fn for_dual_led_board() -> Self {
        let keys = Topology::dual_led_126().lamp_count() / 2;
        Self {
            layout: FrameLayout {
                planes: 2,
                leds_per_plane: keys,
                key_count: keys,
            },
        }
    }

    pub fn layout(&self) -> FrameLayout {
        self.layout
    }

    /// How many colours the output frame holds.
    pub fn color_count(&self) -> usize {
        self.layout.color_count()
    }

    /// Map one driver frame onto `planes * leds_per_plane` physical colours.
    ///
    /// * a frame with one colour per physical LED (126) is in physical order
    ///   already, and is still written through `physical_index` so that a layout
    ///   whose index is not the identity lands correctly;
    /// * a frame with one colour per key (63) is written to every plane of that
    ///   key -- both LEDs of a key light the same colour;
    /// * anything else is refused: a frame that does not cover the board would
    ///   otherwise leave part of it showing the previous picture.
    pub fn physical_frame(&self, frame: &DriverFrame) -> Result<Vec<[u8; 3]>, DriverError> {
        let layout = self.layout;
        let physical = layout.color_count();
        let colors = frame.colors();

        let mut out = vec![[0u8; 3]; physical];

        if colors.len() == physical {
            for key in 0..layout.leds_per_plane {
                for plane in 0..layout.planes {
                    let index = layout.physical_index(key, plane);
                    if let (Some(target), Some(source)) = (out.get_mut(index), colors.get(index)) {
                        *target = *source;
                    }
                }
            }
            return Ok(out);
        }

        // One colour per key, spread over every plane of that key.
        if layout.planes > 1 && colors.len() == layout.leds_per_plane {
            for (key, color) in colors.iter().enumerate() {
                let color = *color;
                for plane in 0..layout.planes {
                    let index = layout.physical_index(key, plane);
                    if let Some(target) = out.get_mut(index) {
                        *target = color;
                    }
                }
            }
            return Ok(out);
        }

        Err(DriverError::ColourCountMismatch {
            found: colors.len(),
            expected: physical,
        })
    }
}

// ---------------------------------------------------------------------------
// the Windows implementation, which is not in this file
// ---------------------------------------------------------------------------

/// Everything the real client needs that is platform-shaped.
///
/// The six IOCTL codes are pure `CTL_CODE` arithmetic, so they are defined on
/// every platform (and tested); only the calls that need a `HANDLE` are
/// Windows-only. `FILE_DEVICE_UNKNOWN` is 0x22, `METHOD_BUFFERED` is 0,
/// `FILE_READ_DATA` is 1 and `FILE_WRITE_DATA` is 2 -- the values
/// `AtkLampArrayPublic.h` passes to the same macro.
pub mod ioctl {
    pub const FILE_DEVICE_UNKNOWN: u32 = 0x0000_0022;
    pub const METHOD_BUFFERED: u32 = 0;
    pub const FILE_READ_DATA: u32 = 0x0001;
    pub const FILE_WRITE_DATA: u32 = 0x0002;

    /// `CTL_CODE` from `winioctl.h`.
    pub const fn ctl_code(device_type: u32, function: u32, method: u32, access: u32) -> u32 {
        (device_type << 16) | (access << 14) | (function << 2) | method
    }

    /// `IOCTL_ATK_VLAMP_GET_INFO`.
    pub const GET_INFO: u32 = ctl_code(FILE_DEVICE_UNKNOWN, 0x800, METHOD_BUFFERED, FILE_READ_DATA);
    /// `IOCTL_ATK_VLAMP_GET_FRAME`.
    pub const GET_FRAME: u32 =
        ctl_code(FILE_DEVICE_UNKNOWN, 0x801, METHOD_BUFFERED, FILE_READ_DATA);
    /// `IOCTL_ATK_VLAMP_GET_STATE`.
    pub const GET_STATE: u32 =
        ctl_code(FILE_DEVICE_UNKNOWN, 0x802, METHOD_BUFFERED, FILE_READ_DATA);
    /// `IOCTL_ATK_VLAMP_SET_AUTONOMOUS`.
    pub const SET_AUTONOMOUS: u32 =
        ctl_code(FILE_DEVICE_UNKNOWN, 0x803, METHOD_BUFFERED, FILE_WRITE_DATA);
    /// `IOCTL_ATK_VLAMP_SET_TOPOLOGY`.
    pub const SET_TOPOLOGY: u32 =
        ctl_code(FILE_DEVICE_UNKNOWN, 0x804, METHOD_BUFFERED, FILE_WRITE_DATA);
    /// `IOCTL_ATK_VLAMP_GET_DESCRIPTOR`.
    pub const GET_DESCRIPTOR: u32 =
        ctl_code(FILE_DEVICE_UNKNOWN, 0x805, METHOD_BUFFERED, FILE_READ_DATA);
    /// Read-only VHF callback counters. Does not consume or modify a frame.
    pub const GET_DIAGNOSTICS: u32 =
        ctl_code(FILE_DEVICE_UNKNOWN, 0x806, METHOD_BUFFERED, FILE_READ_DATA);

    /// `ATK_VLAMP_DEVICE_INTERFACE_GUID` in the byte order a `GUID` has in
    /// memory: `Data1`, `Data2` and `Data3` little-endian, `Data4` as written.
    /// Built by [`guid_le`], so the byte order is derived rather than transcribed.
    pub const DEVICE_INTERFACE_GUID: [u8; 16] = guid_le(
        0x8E7A_1B4C,
        0x3D2F,
        0x4A5B,
        [0x9C, 0x61, 0x7F, 0x0D, 0x2E, 0x5A, 0x9B, 0x31],
    );

    pub const fn guid_le(data1: u32, data2: u16, data3: u16, data4: [u8; 8]) -> [u8; 16] {
        let a = data1.to_le_bytes();
        let b = data2.to_le_bytes();
        let c = data3.to_le_bytes();
        [
            a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], data4[0], data4[1], data4[2], data4[3],
            data4[4], data4[5], data4[6], data4[7],
        ]
    }
}

/// How `WindowsDriverClient` will be put together, and what it has to map.
///
/// Nothing is implemented here: `DeviceIoControl` needs the `windows` crate and a
/// `HANDLE`, and neither belongs in a crate that is meant to be testable on any
/// machine. The shape is recorded so that the implementation is a translation
/// and not a redesign:
///
/// 1. open the device interface through SetupAPI using
///    [`ioctl::DEVICE_INTERFACE_GUID`]; `ERROR_FILE_NOT_FOUND` and
///    `ERROR_PATH_NOT_FOUND` both mean [`DriverError::NotInstalled`];
/// 2. keep the `HANDLE`, and for `GET_*` hand `DeviceIoControl` an output buffer
///    of [`FRAME_ALLOCATED_BYTES`] (416, not 410 -- a larger buffer is always
///    accepted), [`DEVICE_INFO_WIRE_BYTES`] or [`STATE_WIRE_BYTES`];
/// 3. for `SET_*` hand it the bytes from [`encode_set_autonomous`] /
///    [`encode_set_topology`] and no output buffer;
/// 4. pass the bytes straight to [`decode_device_info`], [`decode_frame`],
///    [`decode_state`] and [`decode_descriptor`] -- not to a `#[repr(C)]` twin.
///    The decoders are the ABI guard, and they are the only thing that has to be
///    right;
/// 5. map the failure: `ERROR_NOT_FOUND` -> [`DriverError::NotFound`] (the queue
///    was empty, which is not a fault), `ERROR_INSUFFICIENT_BUFFER` and
///    `STATUS_BUFFER_TOO_SMALL` -> [`DriverError::Truncated`],
///    `STATUS_REVISION_MISMATCH` -> [`DriverError::RevisionMismatch`] or
///    [`DriverError::WrongSize`] depending on which side declared the size, and
///    `ERROR_INVALID_PARAMETER` -> [`DriverError::Os`] with the verbatim message
///    so that a support report can carry it.
///
/// `IOCTL_ATK_VLAMP_GET_FRAME` answering `NotFound` is the poll loop's normal
/// exit, so the client must not turn it into an error string for the user.
#[cfg(windows)]
pub mod windows_client_notes {
    // Placeholder for `WindowsDriverClient`; see the doc comment above.
    // Intentionally empty, so that this compiles on Windows without pretending
    // to work.
}

// ---------------------------------------------------------------------------
// tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vhf_diagnostics_are_not_abi_prefixed_and_short_reads_are_rejected() {
        // Ten 32-bit words from AtkLampArrayIoctl.h. Word 1 is the callback
        // sequence, *not* AbiVersion. LastCompletionStatus is signed.
        let mut bytes: Vec<u8> = [40u32, 139, 64, 75, 0, 4, 51, 0xc000000d, 259, 3]
            .into_iter().flat_map(u32::to_le_bytes).collect();
        assert_eq!(ioctl::GET_DIAGNOSTICS, 0x226018);
        for len in 0..40 {
            assert!(matches!(decode_vhf_diagnostics(&bytes[..len]), Err(DriverError::Truncated { .. })));
        }
        let diag = decode_vhf_diagnostics(&bytes).unwrap();
        assert_eq!((diag.sequence, diag.get_feature, diag.set_feature, diag.write_report), (139, 64, 75, 0));
        assert_eq!((diag.last_report_id, diag.last_len), (4, 51));
        assert_eq!((diag.last_completion, diag.vhf_return, diag.last_stage), (-1073741811, 259, 3));
        bytes[0] = 36;
        assert!(matches!(decode_vhf_diagnostics(&bytes), Err(DriverError::WrongSize { .. })));
    }

    fn rgb(index: u8) -> [u8; 3] {
        [index, index.wrapping_mul(3), 255u8.wrapping_sub(index)]
    }

    fn colors(count: usize) -> Vec<[u8; 3]> {
        (0..count).map(|index| rgb(index as u8)).collect()
    }

    fn keyboard_frame() -> DriverFrame {
        DriverFrame::with_topology(
            TopologyKind::Keyboard63,
            1,
            0,
            false,
            FrameFlags::default(),
            colors(63),
        )
        .expect("63 colours are the keyboard topology")
    }

    fn info(topology: TopologyKind) -> DeviceInfo {
        let geometry = Topology::for_kind(topology);
        DeviceInfo {
            abi_version: ABI_VERSION,
            lamp_count: topology.lamp_count() as u16,
            topology,
            array_kind: u16::from(geometry.array_kind),
            autonomous_mode: false,
            min_update_interval_us: geometry.min_update_interval_us,
            bounding_width_um: geometry.width,
            bounding_height_um: geometry.height,
            bounding_depth_um: geometry.depth,
            committed_frames: 7,
            dropped_frames: 3,
            partial_batches: 2,
            rejected_reports: 5,
            last_rejected_status: -1073741811,
            last_rejected_report_id: 4,
            pending_frames: 8,
        }
    }

    fn state() -> DriverState {
        DriverState {
            abi_version: ABI_VERSION,
            committed_frames: 11,
            dropped_frames: 2,
            partial_batches: 1,
            rejected_reports: 4,
            pending_frames: 6,
            queue_capacity: RING_SLOTS as u32,
            last_rejected_status: -1073741811,
            last_rejected_report_id: 9,
            lamp_count: 126,
            autonomous_mode: true,
            descriptor_length: 321,
        }
    }

    // -- the six round trips ------------------------------------------------

    #[test]
    fn device_info_round_trips_and_is_sixty_bytes() {
        for topology in TopologyKind::all() {
            let original = info(topology);
            let bytes = encode_device_info(&original);
            assert_eq!(bytes.len(), DEVICE_INFO_WIRE_BYTES);
            assert_eq!(
                u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
                DEVICE_INFO_WIRE_BYTES as u32,
                "Size at 0"
            );
            assert_eq!(
                u16::from_le_bytes([bytes[8], bytes[9]]),
                topology.lamp_count() as u16,
                "LampCount at 8"
            );
            assert_eq!(
                u16::from_le_bytes([bytes[10], bytes[11]]),
                marker_for_topology(topology) as u16,
                "TopologyKind at 10"
            );
            assert_eq!(decode_device_info(&bytes), Ok(original));
        }
    }

    #[test]
    fn a_frame_round_trips_for_both_topologies() {
        for topology in TopologyKind::all() {
            let original = DriverFrame::with_topology(
                topology,
                42,
                123_456_789,
                false,
                FrameFlags::COMPLETE.union(FrameFlags::AFTER_PARTIAL),
                colors(topology.lamp_count()),
            )
            .expect("one colour per lamp");

            let bytes = encode_frame(&original);
            assert_eq!(bytes.len(), FRAME_WIRE_BYTES);
            assert_eq!(decode_frame(&bytes), Ok(original));
        }
    }

    #[test]
    fn the_frame_header_sits_at_the_offsets_the_driver_writes() {
        let frame = DriverFrame::with_metadata(
            0x1122_3344,
            0x0102_0304,
            0x5566_7788,
            0x99AA_BBCC,
            0x0101,
            true,
            0x0102_0304_0506_0708,
            true,
            FrameFlags::AUTONOMOUS,
            colors(63),
        )
        .expect("63 colours");

        let bytes = encode_frame(&frame);
        assert_eq!(
            u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
            0x1122_3344,
            "DeviceEpoch at 8"
        );
        assert_eq!(
            u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]),
            0x0102_0304,
            "FrameSequence at 12"
        );
        assert_eq!(
            u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]),
            0x5566_7788,
            "StateSequence at 16"
        );
        assert_eq!(
            u32::from_le_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]),
            0x99AA_BBCC,
            "TopologyVersion at 20"
        );
        assert_eq!(
            u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]),
            FrameFlags::AUTONOMOUS.bits(),
            "Flags at 24"
        );
        assert_eq!(
            u16::from_le_bytes([bytes[28], bytes[29]]),
            63,
            "LampCount at 28"
        );
        assert_eq!(
            u16::from_le_bytes([bytes[30], bytes[31]]),
            1,
            "AutonomousMode at 30"
        );
        assert_eq!(
            u16::from_le_bytes([bytes[32], bytes[33]]),
            0x0101,
            "ControlState at 32"
        );
        assert_eq!(bytes[34], 1, "FrameValid at 34");
        assert_eq!(bytes[35], 0, "Reserved at 35");
        assert_eq!(
            &bytes[36..40],
            &[0, 0, 0, 0],
            "the alignment gap before the u64 stays zero"
        );
        assert_eq!(
            u64::from_le_bytes([
                bytes[40], bytes[41], bytes[42], bytes[43], bytes[44], bytes[45], bytes[46],
                bytes[47],
            ]),
            0x0102_0304_0506_0708,
            "Timestamp100ns at 40"
        );
        assert_eq!(&bytes[48..51], &rgb(0), "the first colour starts at 48");
    }

    #[test]
    fn a_frame_past_the_lamp_count_is_zero_filled_like_the_driver_does_it() {
        let bytes = encode_frame(&keyboard_frame());
        // The driver only copies LampCount * 3 bytes, and zeroes the frame first.
        for index in 63..MAX_LAMPS {
            let at = 48 + index * 3;
            assert_eq!(&bytes[at..at + 3], &[0, 0, 0], "colour {index} is zero");
        }
    }

    #[test]
    fn state_round_trips_and_is_forty_eight_bytes() {
        let original = state();
        let bytes = encode_state(&original);
        assert_eq!(bytes.len(), STATE_WIRE_BYTES);
        assert_eq!(decode_state(&bytes), Ok(original));
    }

    #[test]
    fn set_autonomous_round_trips() {
        for enabled in [false, true] {
            let bytes = encode_set_autonomous(enabled);
            assert_eq!(bytes.len(), SET_AUTONOMOUS_WIRE_BYTES);
            assert_eq!(decode_set_autonomous(&bytes), Ok(enabled));
        }
    }

    #[test]
    fn set_topology_round_trips_and_names_the_lamp_count() {
        for topology in TopologyKind::all() {
            let bytes = encode_set_topology(topology);
            assert_eq!(bytes.len(), SET_TOPOLOGY_WIRE_BYTES);
            assert_eq!(decode_set_topology(&bytes), Ok(topology));
            let selected = decode_set_topology(&bytes).expect("just encoded");
            assert_eq!(selected.lamp_count(), topology.lamp_count());
        }
    }

    #[test]
    fn the_descriptor_round_trips_byte_for_byte() {
        let payload: Vec<u8> = (0..=255u8).cycle().take(517).collect();
        let descriptor = ReportDescriptor::new(payload.clone()).expect("under the limit");
        assert_eq!(descriptor.len(), 517);
        let bytes = encode_descriptor(&descriptor);
        assert_eq!(bytes, payload);
        assert_eq!(decode_descriptor(&bytes), Ok(descriptor));
        assert!(decode_descriptor(&[]).expect("empty is legal").is_empty());
        assert_eq!(
            decode_descriptor(&vec![0u8; DESCRIPTOR_MAX_BYTES + 1]),
            Err(DriverError::DescriptorTooLong {
                found: DESCRIPTOR_MAX_BYTES + 1,
                limit: DESCRIPTOR_MAX_BYTES,
            })
        );
    }

    // -- hostile input ------------------------------------------------------

    #[test]
    fn every_truncation_of_every_output_structure_is_an_error() {
        // The point of the exercise: a short buffer must never be read past its
        // end, and there is no length at which the check is skipped.
        for len in 0..DEVICE_INFO_WIRE_BYTES {
            assert!(
                decode_device_info(&vec![0u8; len]).is_err(),
                "DEVICE_INFO at {len} bytes"
            );
        }
        for len in 0..FRAME_WIRE_BYTES {
            assert!(
                decode_frame(&vec![0u8; len]).is_err(),
                "FRAME at {len} bytes"
            );
        }
        for len in 0..STATE_WIRE_BYTES {
            assert!(
                decode_state(&vec![0u8; len]).is_err(),
                "STATE at {len} bytes"
            );
        }
        for len in 0..SET_AUTONOMOUS_WIRE_BYTES {
            assert!(
                decode_set_autonomous(&vec![0u8; len]).is_err(),
                "SET_AUTONOMOUS at {len} bytes"
            );
            assert!(
                decode_set_topology(&vec![0u8; len]).is_err(),
                "SET_TOPOLOGY at {len} bytes"
            );
        }
    }

    #[test]
    fn a_truncated_buffer_names_what_it_needed() {
        // Cut a buffer whose header is intact, so the failure is a missing field
        // rather than a bogus Size: the read that runs out is the first one past
        // the end, and the error says which byte count was wanted.
        let full = encode_device_info(&info(TopologyKind::Keyboard63));
        assert_eq!(
            decode_device_info(&full[..12]),
            Err(DriverError::Truncated {
                what: "ATK_VLAMP_DEVICE_INFO",
                // The autonomous-mode field is read first because it needs
                // validating, so 12 bytes run out there rather than at 14.
                needed: 16,
                got: 12,
            })
        );

        // With a header that is itself nonsense, the Size check fires first --
        // there is no point reading fields of a structure the driver says is
        // smaller than this build speaks.
        assert_eq!(
            decode_device_info(&[0u8; 10]),
            Err(DriverError::WrongSize {
                what: "ATK_VLAMP_DEVICE_INFO",
                found: 0,
                expected: DEVICE_INFO_WIRE_BYTES as u32,
            })
        );
    }

    #[test]
    fn a_buffer_of_the_wrong_abi_version_is_refused() {
        let mut bytes = encode_device_info(&info(TopologyKind::Keyboard63));
        // A version that is wrong by definition: the previous ABI, so this reads
        // the same way whatever the current constant happens to be.
        let stale = ABI_VERSION - 1;
        bytes[4..8].copy_from_slice(&stale.to_le_bytes());
        assert_eq!(
            decode_device_info(&bytes),
            Err(DriverError::RevisionMismatch {
                found: stale,
                expected: ABI_VERSION,
            })
        );

        let mut bytes = encode_frame(&keyboard_frame());
        bytes[4..8].copy_from_slice(&99u32.to_le_bytes());
        assert!(matches!(
            decode_frame(&bytes),
            Err(DriverError::RevisionMismatch { found: 99, .. })
        ));
    }

    #[test]
    fn a_declared_size_smaller_than_the_structure_is_refused() {
        let mut bytes = encode_state(&state());
        bytes[0..4].copy_from_slice(&8u32.to_le_bytes());
        assert_eq!(
            decode_state(&bytes),
            Err(DriverError::WrongSize {
                what: "ATK_VLAMP_STATE",
                found: 8,
                expected: STATE_WIRE_BYTES as u32,
            })
        );
    }

    #[test]
    fn the_frame_decoder_accepts_the_padded_size_the_driver_reports() {
        // 432 is sizeof(ATK_VLAMP_FRAME); 426 carry data. A decoder that insisted
        // on 426 would reject every real frame.
        let frame = DriverFrame::with_topology(
            TopologyKind::DualLed126,
            9,
            0,
            false,
            FrameFlags::COMPLETE,
            colors(126),
        )
        .expect("126 colours");
        let mut bytes = encode_frame(&frame);
        assert_eq!(bytes.len(), FRAME_WIRE_BYTES);
        bytes.resize(FRAME_ALLOCATED_BYTES, 0);
        let decoded = decode_frame(&bytes).expect("the tail padding is ignored");
        assert_eq!(decoded.lamp_count(), 126);
        assert_eq!(decoded.colors(), frame.colors());
        assert_eq!(decoded.frame_sequence, 9);
    }

    #[test]
    fn an_illegal_lamp_count_is_refused_where_a_frame_is_built_or_decoded() {
        for bad in [0usize, 1, 62, 64, 999] {
            assert_eq!(
                DriverFrame::new(1, 0, false, FrameFlags::default(), colors(bad)),
                Err(DriverError::BadLampCount { found: bad as u16 }),
                "{bad} colours"
            );
        }

        // And from the wire: LampCount is the field a decoder has to trust.
        for bad in [0u16, 64, 999] {
            let mut bytes = encode_frame(&keyboard_frame());
            bytes[28..30].copy_from_slice(&bad.to_le_bytes());
            assert_eq!(
                decode_frame(&bytes),
                Err(DriverError::BadLampCount { found: bad })
            );
        }
    }

    #[test]
    fn an_illegal_topology_selector_is_refused() {
        for bad in [2u32, 3, 64, 999, u32::MAX] {
            let mut bytes = encode_set_topology(TopologyKind::Keyboard63);
            bytes[4..8].copy_from_slice(&bad.to_le_bytes());
            assert_eq!(
                decode_set_topology(&bytes),
                Err(DriverError::BadTopology { found: bad })
            );
        }
    }

    #[test]
    fn the_zero_selector_is_the_default_keyboard_topology() {
        // ATK_VLAMP_TOPOLOGY_KEYBOARD_63 is 0, so rejecting 0 would reject the
        // default device. What is refused is a value selecting no topology at
        // all -- see the test above.
        assert_eq!(topology_for_marker(0), Ok(TopologyKind::Keyboard63));
        assert_eq!(topology_for_marker(1), Ok(TopologyKind::DualLed126));
        assert_eq!(marker_for_topology(TopologyKind::Keyboard63), 0);
        assert_eq!(marker_for_topology(TopologyKind::DualLed126), 1);
    }

    #[test]
    fn an_illegal_autonomous_mode_is_refused() {
        for bad in [2u32, 7, u32::MAX] {
            let mut bytes = encode_set_autonomous(true);
            bytes[4..8].copy_from_slice(&bad.to_le_bytes());
            assert_eq!(
                decode_set_autonomous(&bytes),
                Err(DriverError::BadAutonomousMode { found: bad })
            );
        }
    }

    #[test]
    fn a_set_request_with_the_wrong_declared_size_is_refused_like_the_driver() {
        let mut bytes = encode_set_autonomous(true);
        bytes[0..4].copy_from_slice(&16u32.to_le_bytes());
        assert_eq!(
            decode_set_autonomous(&bytes),
            Err(DriverError::WrongSize {
                what: "ATK_VLAMP_SET_AUTONOMOUS",
                found: 16,
                expected: SET_AUTONOMOUS_WIRE_BYTES as u32,
            })
        );
    }

    // -- the mock driver ----------------------------------------------------

    #[test]
    fn an_empty_queue_returns_invalid_frame_snapshot_and_consumes_nothing() {
        let mut server = MockDriverServer::default();
        let frame = decode_frame(&server.get_frame().expect("snapshot always succeeds"))
            .expect("valid v2 frame");
        assert!(!frame.frame_valid);
        assert_eq!(frame.frame_sequence, 0);
        assert_eq!(frame.device_epoch, 1);
        assert_eq!(frame.state_sequence, 1);
        assert_eq!(frame.topology_version, 1);
        assert_eq!(frame.control_state, 0);
        assert_eq!(frame.timestamp_100ns, 0);
        assert!(frame.colors().iter().all(|c| *c == [0, 0, 0]));
        assert_eq!(server.counters().frames_taken, 0);
        assert_eq!(server.pending_frames(), 0);

        // Multiple reads return the same invalid snapshot.
        let frame2 = decode_frame(&server.get_frame().expect("snapshot always succeeds"))
            .expect("valid v2 frame");
        assert_eq!(frame, frame2);
    }

    #[test]
    fn the_ring_keeps_the_newest_eight_and_get_frame_is_non_destructive_snapshot() {
        let mut server = MockDriverServer::default();
        let payload = colors(63);

        for index in 0..20u32 {
            let sequence = server
                .commit(&payload, FrameFlags::default(), u64::from(index))
                .expect("63 colours fit the 63-lamp topology");
            assert_eq!(sequence, index + 1, "sequences start at 1 and are dense");
        }

        let counters = server.counters();
        assert_eq!(counters.frames_pushed, 20);
        assert_eq!(counters.dropped_frames, 12, "the oldest twelve were lost");
        assert_eq!(counters.frames_taken, 0);
        assert_eq!(server.pending_frames(), RING_SLOTS);

        // GET_FRAME returns a non-destructive snapshot of the latest committed frame.
        let first = decode_frame(&server.get_frame().expect("snapshot")).expect("valid");
        let second = decode_frame(&server.get_frame().expect("snapshot")).expect("valid");
        assert_eq!(first, second);
        assert!(first.frame_valid);
        assert_eq!(first.frame_sequence, 20);
        assert_eq!(first.device_epoch, 1);
        assert_eq!(first.state_sequence, 21);
        assert_eq!(first.topology_version, 1);
        assert_eq!(server.counters().frames_taken, 2);
        assert_eq!(
            server.counters().frames_pushed,
            20,
            "nothing else was pushed"
        );
        assert_eq!(server.pending_frames(), RING_SLOTS, "snapshot does not pop");
    }

    #[test]
    fn state_reports_the_ring_and_the_counters_without_consuming_a_frame() {
        let mut server = MockDriverServer::default();
        let payload = colors(63);
        for _ in 0..10 {
            server
                .commit(&payload, FrameFlags::default(), 0)
                .expect("63 colours");
        }
        server.note_partial_batch();
        server.note_rejected_report(-1073741811, 4);

        let state = decode_state(&server.get_state()).expect("the mock produced this");
        assert_eq!(state.pending_frames, RING_SLOTS as u32);
        assert_eq!(state.queue_capacity, RING_SLOTS as u32);
        assert_eq!(state.committed_frames, 10);
        assert_eq!(state.dropped_frames, 2);
        assert_eq!(state.partial_batches, 1);
        assert_eq!(state.rejected_reports, 1);
        assert_eq!(state.last_rejected_status, -1073741811);
        assert_eq!(state.last_rejected_report_id, 4);
        assert_eq!(state.lamp_count, 63);
        assert_eq!(
            state.descriptor_length as usize,
            server.get_descriptor().len()
        );
        assert_eq!(
            server.pending_frames(),
            RING_SLOTS,
            "GET_STATE is not a consumer"
        );
    }

    #[test]
    fn a_committed_frame_carries_complete_and_the_autonomous_flag() {
        let mut server = MockDriverServer::default();
        server
            .commit(&colors(63), FrameFlags::default(), 0)
            .expect("63 colours");

        let frame = decode_frame(&server.get_frame().expect("one frame")).expect("valid");
        assert!(frame.frame_valid);
        assert!(frame.flags.contains(FrameFlags::COMPLETE));
        assert!(!frame.flags.contains(FrameFlags::AUTONOMOUS));
        assert!(!frame.autonomous_mode);
        assert_eq!(frame.control_state, 0);

        server.set_autonomous_via_hid(true);
        server
            .commit(&colors(63), FrameFlags::AFTER_PARTIAL, 0)
            .expect("63 colours");
        let frame = decode_frame(&server.get_frame().expect("one frame")).expect("valid");
        assert!(frame.flags.contains(FrameFlags::AUTONOMOUS));
        assert!(
            frame.flags.contains(FrameFlags::AFTER_PARTIAL),
            "the caller's own flag survives"
        );
        assert!(frame.autonomous_mode);
        assert_eq!(frame.control_state, 1);
        assert!(server.autonomous_mode());
    }

    #[test]
    fn deprecated_set_ioctls_return_not_supported_and_leave_state_unchanged() {
        let mut server = MockDriverServer::default();
        server
            .commit(&colors(63), FrameFlags::default(), 0)
            .expect("63 colours");

        assert_eq!(
            server.set_autonomous(&encode_set_autonomous(true)),
            Err(DriverError::NotSupported {
                what: "IOCTL_ATK_VLAMP_SET_AUTONOMOUS",
            })
        );
        assert!(!server.autonomous_mode());

        assert_eq!(
            server.set_topology(&encode_set_topology(TopologyKind::DualLed126)),
            Err(DriverError::NotSupported {
                what: "IOCTL_ATK_VLAMP_SET_TOPOLOGY",
            })
        );
        assert_eq!(server.topology(), TopologyKind::Keyboard63);
        assert_eq!(server.pending_frames(), 1, "nothing was cleared");
    }

    #[test]
    fn the_mock_answers_get_info_from_the_topology_table() {
        for topology in TopologyKind::all() {
            let server = MockDriverServer::new(topology);
            let info = decode_device_info(&server.get_info()).expect("valid");
            let geometry = Topology::for_kind(topology);
            assert_eq!(info.abi_version, ABI_VERSION);
            assert_eq!(u32::from(info.lamp_count), topology.lamp_count() as u32);
            assert_eq!(info.topology, topology);
            assert_eq!(u32::from(info.array_kind), u32::from(geometry.array_kind));
            assert_eq!(info.min_update_interval_us, geometry.min_update_interval_us);
            assert_eq!(info.bounding_width_um, geometry.width);
            assert_eq!(info.bounding_height_um, geometry.height);
            assert_eq!(info.bounding_depth_um, geometry.depth);
            assert_eq!(info.topology_lamp_count(), topology.lamp_count());
        }
    }

    #[test]
    fn the_two_topologies_share_one_report_descriptor() {
        // AtkLampArrayPublic.h: "The report descriptor is identical for both
        // (descriptor.rs asserts that), so this does not re-enumerate the
        // device." If this ever fails, that comment is wrong.
        let keyboard = MockDriverServer::new(TopologyKind::Keyboard63);
        let dual = MockDriverServer::new(TopologyKind::DualLed126);
        assert!(!keyboard.get_descriptor().is_empty());
        assert_eq!(keyboard.get_descriptor(), dual.get_descriptor());
    }

    // -- the client trait ---------------------------------------------------

    #[test]
    fn the_mock_client_reaches_the_server_through_the_wire_format() {
        let mut client = MockDriverClient::new(TopologyKind::Keyboard63);
        let info = client.info().expect("the mock answers");
        assert_eq!(info.lamp_count, 63);

        let before = client
            .next_frame()
            .expect("snapshot before commit succeeds");
        assert!(!before.frame_valid);
        assert_eq!(before.frame_sequence, 0);

        client
            .server_mut()
            .commit(&colors(63), FrameFlags::default(), 42)
            .expect("63 colours");

        let frame = client.next_frame().expect("one frame is waiting");
        assert!(frame.frame_valid);
        assert_eq!(frame.frame_sequence, 1);
        assert_eq!(frame.timestamp_100ns, 42);
        assert_eq!(frame.colors(), colors(63).as_slice());

        // Non-destructive snapshot: reading again yields the same frame.
        let again = client.next_frame().expect("snapshot is repeatable");
        assert_eq!(again, frame);

        assert_eq!(
            client.set_autonomous(true),
            Err(DriverError::NotSupported {
                what: "IOCTL_ATK_VLAMP_SET_AUTONOMOUS",
            })
        );
        assert_eq!(
            client.set_topology(TopologyKind::DualLed126),
            Err(DriverError::NotSupported {
                what: "IOCTL_ATK_VLAMP_SET_TOPOLOGY",
            })
        );

        let descriptor = client.descriptor().expect("the mock builds one");
        assert!(!descriptor.is_empty());
        assert_eq!(
            descriptor.len(),
            client.state().expect("valid").descriptor_length as usize
        );
    }

    #[test]
    fn an_unavailable_driver_reports_not_installed_everywhere() {
        let mut client = UnavailableDriverClient::new();
        assert_eq!(client.info(), Err(DriverError::NotInstalled));
        assert_eq!(client.next_frame(), Err(DriverError::NotInstalled));
        assert_eq!(client.state(), Err(DriverError::NotInstalled));
        assert_eq!(client.set_autonomous(true), Err(DriverError::NotInstalled));
        assert_eq!(
            client.set_topology(TopologyKind::DualLed126),
            Err(DriverError::NotInstalled)
        );
        assert_eq!(client.descriptor(), Err(DriverError::NotInstalled));
        assert!(client.reason().contains("not installed"));
        assert_eq!(
            UnavailableDriverClient::with_reason("no device node").reason(),
            "no device node"
        );
    }

    // -- logical lamps to physical LEDs -------------------------------------

    #[test]
    fn a_sixty_three_lamp_frame_lights_both_leds_of_every_key() {
        let source = LampArraySource::for_dual_led_board();
        let layout = source.layout();
        assert_eq!(layout.planes, 2);
        assert_eq!(layout.leds_per_plane, 63);
        assert_eq!(source.color_count(), MAX_LAMPS);

        let physical = source
            .physical_frame(&keyboard_frame())
            .expect("a 63-lamp frame maps");

        // Every index, not just a sample: a mapping that is off by one key is
        // visible only at the seam, and only to this assertion.
        let mut seen = Vec::new();
        for key in 0..63usize {
            let upper = layout.physical_index(key, 0);
            let lower = layout.physical_index(key, 1);
            assert_eq!(upper, key * 2, "key {key} upper LED");
            assert_eq!(lower, key * 2 + 1, "key {key} lower LED");
            assert_eq!(physical[upper], rgb(key as u8), "key {key} upper colour");
            assert_eq!(physical[lower], rgb(key as u8), "key {key} lower colour");
            seen.push(upper);
            seen.push(lower);
        }
        seen.sort_unstable();
        assert_eq!(seen, (0..MAX_LAMPS).collect::<Vec<_>>(), "all 126 touched");
    }

    #[test]
    fn a_hundred_and_twenty_six_lamp_frame_maps_index_for_index() {
        let source = LampArraySource::for_dual_led_board();
        let layout = source.layout();
        let frame = DriverFrame::with_topology(
            TopologyKind::DualLed126,
            1,
            0,
            false,
            FrameFlags::COMPLETE,
            colors(126),
        )
        .expect("126 colours");

        let physical = source
            .physical_frame(&frame)
            .expect("a 126-lamp frame maps");
        assert_eq!(physical.len(), MAX_LAMPS);
        for (index, color) in physical.iter().enumerate() {
            assert_eq!(*color, rgb(index as u8), "physical LED {index}");
        }

        // The 126-lamp order is the interleaved order the layout already names,
        // which is where the two paths agree about lamp 2k and 2k+1.
        for key in 0..63usize {
            assert_eq!(layout.physical_index(key, 0), key * 2);
            assert_eq!(layout.physical_index(key, 1), key * 2 + 1);
        }
    }

    #[test]
    fn a_colour_count_that_does_not_fit_the_geometry_is_refused() {
        let source = LampArraySource::for_dual_led_board();

        // A single-plane 126-LED layout cannot take one colour per key: there is
        // no second plane to put it on, so the count does not line up.
        let single_plane = LampArraySource::new(FrameLayout {
            planes: 1,
            leds_per_plane: 126,
            key_count: 63,
        })
        .expect("126 LEDs in one plane");
        assert_eq!(
            single_plane.physical_frame(&keyboard_frame()),
            Err(DriverError::ColourCountMismatch {
                found: 63,
                expected: 126,
            })
        );

        // The dual board takes it, so the refusal above is about the geometry and
        // not about the frame.
        assert!(source.physical_frame(&keyboard_frame()).is_ok());
    }

    #[test]
    fn a_layout_that_cannot_describe_this_board_is_refused() {
        for layout in [
            FrameLayout {
                planes: 0,
                leds_per_plane: 63,
                key_count: 63,
            },
            FrameLayout {
                planes: 2,
                leds_per_plane: 0,
                key_count: 0,
            },
            FrameLayout {
                planes: 2,
                leds_per_plane: 128,
                key_count: 128,
            },
        ] {
            assert_eq!(
                LampArraySource::new(layout),
                Err(DriverError::UnsupportedLayout {
                    planes: layout.planes,
                    leds_per_plane: layout.leds_per_plane,
                }),
                "{layout:?}"
            );
        }
    }

    #[test]
    fn a_frame_built_for_the_wrong_topology_is_refused() {
        assert_eq!(
            DriverFrame::with_topology(
                TopologyKind::DualLed126,
                1,
                0,
                false,
                FrameFlags::default(),
                colors(63),
            ),
            Err(DriverError::ColourCountMismatch {
                found: 63,
                expected: 126,
            })
        );
    }

    // -- the constants the .h defines ---------------------------------------

    #[test]
    fn the_ioctl_codes_match_ctl_code_arithmetic() {
        // CTL_CODE(0x22, function, METHOD_BUFFERED, access)
        assert_eq!(ioctl::GET_INFO, 0x0022_6000);
        assert_eq!(ioctl::GET_FRAME, 0x0022_6004);
        assert_eq!(ioctl::GET_STATE, 0x0022_6008);
        assert_eq!(ioctl::SET_AUTONOMOUS, 0x0022_A00C);
        assert_eq!(ioctl::SET_TOPOLOGY, 0x0022_A010);
        assert_eq!(ioctl::GET_DESCRIPTOR, 0x0022_6014);
    }

    #[test]
    fn the_interface_guid_is_stored_in_guid_memory_order() {
        // {8E7A1B4C-3D2F-4A5B-9C61-7F0D2E5A9B31}
        assert_eq!(
            ioctl::DEVICE_INTERFACE_GUID,
            [
                0x4C, 0x1B, 0x7A, 0x8E, 0x2F, 0x3D, 0x5B, 0x4A, 0x9C, 0x61, 0x7F, 0x0D, 0x2E, 0x5A,
                0x9B, 0x31,
            ]
        );
    }

    #[test]
    fn the_wire_size_constants_agree_with_the_lamp_limit() {
        assert_eq!(MAX_LAMPS, TopologyKind::DualLed126.lamp_count());
        assert_eq!(FRAME_WIRE_BYTES, 48 + MAX_LAMPS * 3);
        assert_eq!(FRAME_ALLOCATED_BYTES, 432);
        assert_eq!(RING_SLOTS, 8);
        assert_eq!(topology_for_lamp_count(63), Some(TopologyKind::Keyboard63));
        assert_eq!(topology_for_lamp_count(126), Some(TopologyKind::DualLed126));
        assert_eq!(topology_for_lamp_count(64), None);
    }
}
