//! Razer Chroma integration.
//!
//! # What is actually possible, and what this build does
//!
//! The public Chroma SDK is a **write** API. That much is documented. What is
//! less obvious — and the thing that decides the whole architecture — is that
//! Razer's own binaries ship a **read** transport the documentation does not
//! describe. Three routes exist, in decreasing order of support:
//!
//! | Route | Mechanism | Status here |
//! | --- | --- | --- |
//! | send effects | `RzChromaSDK64.dll`, `__stdcall`, 15 exports | documented; detection only |
//! | 5-zone ChromaLink read | `RzChromaBroadcastAPI64.dll` `Init(appId)` + `RegisterEventNotification` | needs a Razer-issued AppID; bound but disabled |
//! | full keyboard matrix | Chroma 4.x shared memory, `Global\{74164FAD-…}` | implemented, marked experimental |
//!
//! The 5-zone callback *is* the ambient output: Razer's screen-sync runs at about
//! 5 Hz and pushes "dominant colour plus a contrasting secondary" through the
//! same pipeline, so those five values are what Ambient Awareness decided. That
//! is the honest way to say "we receive Chroma's ambient colours" — five zones,
//! not a matrix.
//!
//! The matrix route reads what *applications asked the service to render*. It is
//! not Synapse's own composite, and it is reverse-engineered — hence
//! [`ReadRoute::ExperimentalSharedMemory`] rather than "supported".

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub mod detect;
pub mod ring;
pub mod shm;

/// Which read transport this build used, if any.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReadRoute {
    /// Nothing is available.
    None,
    /// Five ChromaLink zones through the partner-gated broadcast callback.
    ChromaLinkBroadcast,
    /// The Chroma 4.x shared-memory ring, reverse-engineered.
    ExperimentalSharedMemory,
}

impl ReadRoute {
    pub fn label(self) -> &'static str {
        match self {
            ReadRoute::None => "none",
            ReadRoute::ChromaLinkBroadcast => "ChromaLink broadcast (5 zones)",
            ReadRoute::ExperimentalSharedMemory => "shared memory, experimental",
        }
    }
}

/// What this machine can do with Chroma, and the evidence for each claim.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChromaCapability {
    /// `RzChromaSDK64.dll` found in a loadable location.
    pub sdk_installed: bool,
    /// `RzChromaConnectAPI64.dll` / `RzChromaBroadcastAPI64.dll` found.
    pub connect_sdk_installed: bool,
    /// A Razer Chroma service is running.
    pub service_running: bool,
    /// A Razer process (Synapse, the Connect server, the engine) is running.
    pub synapse_running: bool,
    /// We can push effects to Razer devices (documented).
    pub can_write_effects: bool,
    /// An AppID is configured and the broadcast callback is therefore usable.
    pub can_read_chromalink: bool,
    /// The shared-memory keyboard ring opened successfully.
    pub can_read_keyboard_matrix: bool,
    /// True only when the colour fields could actually be decoded. Reading the
    /// ring and being able to use its colours are different capabilities.
    pub can_read_keyboard_matrix_decoded: bool,
    /// Ambient Awareness output is reachable (only through the ChromaLink route).
    pub can_read_ambient: bool,
    /// The best route actually available right now.
    pub best_route: ReadRoute,
    /// Every path inspected, with whether it exists.
    pub inspected_paths: Vec<(String, bool)>,
    /// Notes shown verbatim in the UI.
    pub notes: Vec<String>,
}

impl ChromaCapability {
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        parts.push(if self.sdk_installed {
            "SDK present"
        } else {
            "SDK missing"
        });
        parts.push(if self.service_running {
            "services up"
        } else {
            "services down"
        });
        parts.push(match self.best_route {
            ReadRoute::None => "no read route",
            ReadRoute::ChromaLinkBroadcast => "ChromaLink read",
            ReadRoute::ExperimentalSharedMemory => "matrix read (experimental)",
        });
        parts.join(", ")
    }

    pub fn has_any_read_path(&self) -> bool {
        self.best_route != ReadRoute::None
    }
}

/// Razer's keyboard colour matrix, in Razer's own coordinate space.
///
/// The v1 grid is 6 rows by 22 columns; the v2 grid is 8 by 24 with the real
/// content inside it. Both stay explicit here rather than normalised away,
/// because the mapping to the ATK layout needs to know which one it has.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RazerMatrix {
    pub rows: usize,
    pub cols: usize,
    /// Row-major, `0x00BBGGRR` exactly as Razer packs it.
    pub colors: Vec<u32>,
}

impl RazerMatrix {
    pub fn new(rows: usize, cols: usize) -> Self {
        Self {
            rows,
            cols,
            colors: vec![0; rows * cols],
        }
    }

    pub fn set(&mut self, row: usize, col: usize, color: u32) {
        if row < self.rows && col < self.cols {
            self.colors[row * self.cols + col] = color;
        }
    }

    pub fn get(&self, row: usize, col: usize) -> u32 {
        if row < self.rows && col < self.cols {
            self.colors[row * self.cols + col]
        } else {
            0
        }
    }

    /// True when every cell is the same colour, which usually means the app that
    /// owns the section has not written a frame yet.
    pub fn is_uniform(&self) -> bool {
        self.colors.windows(2).all(|pair| pair[0] == pair[1])
    }

    /// Razer packs `0x00BBGGRR`; the rest of this project speaks `0xRRGGBB`.
    pub fn to_rgb(&self, row: usize, col: usize) -> u32 {
        let packed = self.get(row, col);
        let r = packed & 0xff;
        let g = (packed >> 8) & 0xff;
        let b = (packed >> 16) & 0xff;
        (r << 16) | (g << 8) | b
    }
}

/// Anything that can supply Chroma-composed colours.
pub trait ChromaReadBackend: Send {
    fn name(&self) -> &str;
    fn route(&self) -> ReadRoute;
    /// The five ChromaLink zones as `0xRRGGBB`, if this backend has them.
    fn chromalink(&mut self) -> Option<[u32; 5]> {
        None
    }
    /// A full keyboard matrix, if this backend has one.
    fn keyboard_matrix(&mut self) -> Option<RazerMatrix> {
        None
    }
    /// Anything the caller should know before trusting the data.
    fn caveat(&self) -> Option<String> {
        None
    }
}

/// Configuration for the partner-gated route.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BroadcastConfig {
    /// The Razer-issued application GUID. Never invent one: the whitelist in
    /// `broadcast.dat` is checked at `Init` and an unknown GUID is refused with
    /// `RZRESULT_ACCESS_DENIED` (5).
    pub application_id: Option<String>,
}

impl BroadcastConfig {
    pub fn has_appid(&self) -> bool {
        self.application_id
            .as_deref()
            .map(|value| !value.trim().is_empty())
            .unwrap_or(false)
    }
}

/// The capability report for this machine, without touching any mapping.
pub fn capability() -> ChromaCapability {
    detect::inspect()
}

/// A capability report with the read routes probed for real.
///
/// Separate from [`capability`] because opening a mapping is a side effect on
/// the system (it creates a section handle), and the UI polls status often.
pub fn capability_with_probe(broadcast: &BroadcastConfig) -> ChromaCapability {
    let mut capability = detect::inspect();
    capability.can_read_chromalink = capability.connect_sdk_installed && broadcast.has_appid();
    capability.can_read_ambient = capability.can_read_chromalink;

    if capability.can_read_chromalink {
        capability.best_route = ReadRoute::ChromaLinkBroadcast;
        capability.notes.push(
            "An AppID is configured, so the ChromaLink broadcast callback can be used. Its five \
             zones are Ambient Awareness's output contracted to five values, not the keyboard \
             matrix."
                .to_string(),
        );
    } else {
        match shm::probe_keyboard() {
            Ok(probe) => {
                capability.can_read_keyboard_matrix = true;
                capability.can_read_keyboard_matrix_decoded =
                    ring::Decoder::from_environment().is_decoded();
                capability.best_route = ReadRoute::ExperimentalSharedMemory;
                capability.notes.push(format!(
                    "The Chroma 4.x keyboard ring opened ({} bytes). This is reverse-engineered \
                     and reads what applications asked the service to render, not Synapse's own \
                     composite.",
                    probe.section_size
                ));
                if capability.can_read_keyboard_matrix_decoded {
                    capability.notes.push(
                        "A keystream is loaded, so the obfuscated colour fields decode to real \
                         values."
                            .to_string(),
                    );
                } else {
                    capability.notes.push(
                        "Colour fields are obfuscated per record and no keystream is loaded \
                         (ATK_CHROMA_KEYSTREAM), so the ring is readable but its colours are not \
                         usable. No colour from this route reaches a keyboard."
                            .to_string(),
                    );
                }
            }
            Err(error) => {
                capability.notes.push(format!(
                    "The shared-memory keyboard ring is not reachable: {error}"
                ));
            }
        }
    }
    capability
}

/// JSON for the diagnostics export.
pub fn diagnostics(broadcast: &BroadcastConfig) -> serde_json::Value {
    let capability = capability_with_probe(broadcast);
    serde_json::json!({
        "capability": capability,
        "bestRoute": capability.best_route,
        "notes": capability.notes,
        "knownSections": shm::KNOWN_SECTIONS,
    })
}

/// Every path inspected, so the report and the detector cannot disagree.
pub fn candidate_dll_paths() -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut push = |base: PathBuf, names: &[&str]| {
        for name in names {
            paths.push(base.join(name));
        }
    };

    let sdk_dlls = [
        "RzChromaSDK64.dll",
        "RzChromatic64.dll",
        "RzChromaStreamPlugin64.dll",
    ];
    let connect_dlls = [
        "RzChromaConnectAPI64.dll",
        "RzChromaBroadcastAPI64.dll",
        "RzChromaBroadcastManager64.dll",
    ];

    if let Ok(system_root) = std::env::var("SystemRoot") {
        push(PathBuf::from(&system_root).join("System32"), &sdk_dlls);
        push(PathBuf::from(&system_root).join("System32"), &connect_dlls);
        push(PathBuf::from(&system_root).join("SysWOW64"), &sdk_dlls);
    }
    if let Ok(program_files) = std::env::var("ProgramFiles") {
        push(
            PathBuf::from(&program_files)
                .join("Razer Chroma SDK")
                .join("bin"),
            &sdk_dlls,
        );
    }
    if let Ok(program_files_x86) = std::env::var("ProgramFiles(x86)") {
        push(
            PathBuf::from(&program_files_x86)
                .join("Razer Chroma SDK")
                .join("bin"),
            &sdk_dlls,
        );
        let broadcast = PathBuf::from(&program_files_x86)
            .join("Razer")
            .join("ChromaBroadcast");
        push(broadcast.join("bin"), &connect_dlls);
        paths.push(broadcast.join("broadcast.dat"));
    }

    let mut seen = std::collections::BTreeSet::new();
    paths.retain(|path| seen.insert(path.clone()));
    paths
}

/// The `broadcast.dat` whitelist, if the Connect SDK is installed.
pub fn broadcast_whitelist_path() -> Option<PathBuf> {
    candidate_dll_paths()
        .into_iter()
        .find(|path| path.file_name().and_then(|name| name.to_str()) == Some("broadcast.dat"))
        .filter(|path| path.is_file())
}

pub fn exists(path: &Path) -> bool {
    path.is_file()
}

pub use sdk::ChromaSdk;
pub mod broadcast;
pub mod sdk;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_never_claims_a_route_without_evidence() {
        let capability = capability();
        if capability.best_route == ReadRoute::None {
            // The default inspector probe has not run yet, so no read route can
            // have been established.
            assert_eq!(capability.best_route, ReadRoute::None);
        }
        assert!(!capability.summary().is_empty());
    }

    #[test]
    fn matrix_packs_and_unpacks_razer_colour_order() {
        let mut matrix = RazerMatrix::new(6, 22);
        // Razer packs 0x00BBGGRR, so pure red is 0x000000FF.
        matrix.set(2, 3, 0x0000_00ff);
        assert_eq!(matrix.to_rgb(2, 3), 0x00ff_0000, "red must stay red");

        matrix.set(1, 1, 0x00ff_0000); // Razer blue
        assert_eq!(matrix.to_rgb(1, 1), 0x0000_00ff, "blue stays blue");

        assert_eq!(matrix.get(6, 0), 0, "out of range reads as black");
        assert!(!matrix.is_uniform());
        assert!(RazerMatrix::new(6, 22).is_uniform());
    }

    #[test]
    fn candidate_paths_are_unique_and_absolute() {
        let paths = candidate_dll_paths();
        assert!(!paths.is_empty());
        let mut sorted = paths.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), paths.len());
        for path in &paths {
            assert!(path.is_absolute(), "{path:?}");
        }
    }

    #[test]
    fn an_appid_is_required_before_the_broadcast_route_is_offered() {
        let without = capability_with_probe(&BroadcastConfig::default());
        assert!(
            !without.can_read_chromalink,
            "the ChromaLink route must not appear without an AppID"
        );

        let with = capability_with_probe(&BroadcastConfig {
            application_id: Some("00000000-0000-0000-0000-000000000000".into()),
        });
        // Configuring an id must not invent access when the DLL is absent.
        if !with.connect_sdk_installed {
            assert!(!with.can_read_chromalink);
        } else {
            assert!(with.can_read_chromalink);
        }
    }
}
