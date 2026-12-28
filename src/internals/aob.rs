//! Every byte pattern ("array of bytes") the suite scans the game's code for.
//!
//! Patterns live here, not in the tweaks, so there is one place to look when a game update
//! breaks them. Each entry says what it is meant to find and which build of the game it was
//! written against; the assembly it matches is in the comments beside the bytes. `_` matches
//! any byte.
//!
//! When a pattern stops matching after an update, find the same code in the new build, fix the
//! bytes, and set `version` to that build. An entry is grouped under the tweak that uses it.

use memory_rs::generate_aob_pattern;
use memory_rs::internal::memory::MemoryPattern;
use memory_rs::internal::memory_region::MemoryRegion;

/// Game builds patterns were written against, as `major.minor.patch-steam.<depot>.<manifest>`
/// (the Steam depot and manifest ids pin the exact executable). `unknown` stands in for
/// whatever wasn't recorded.
pub mod version {
    pub const V1_15_33: &str = "1.15.33-steam.573091.1574296406326190892";
    pub const V1_15_32: &str = "1.15.32-steam.573091.2427861297168578550";
    pub const V1_15_28: &str = "1.15.28-steam.573091.4213864598073826592";
    pub const V1_15_27: &str = "1.15.27-steam.573091.2886217880485175209";
    pub const V1_15_19: &str = "1.15.19-steam.unknown.unknown";
    pub const V1_15_1: &str = "1.15.1-steam.unknown.unknown";
    pub const V1_12_7: &str = "1.12.7-steam.unknown.unknown";
    pub const V1_12_2: &str = "1.12.2-steam.unknown.unknown";
    /// The game version wasn't recorded either. The entry's doc comment says when the pattern
    /// was written, which bounds it.
    pub const UNKNOWN: &str = "unknown-steam.unknown.unknown";
}

/// A byte pattern and where it comes from.
pub struct Aob {
    /// What the pattern is meant to find.
    pub finds: &'static str,
    /// The game build the pattern was written against (see [`version`]). It may well match
    /// other builds; this is the one it is known to be right for.
    pub version: &'static str,
    /// Builds the pattern (public so `private/aob.rs` can define patterns the same way).
    pub build: fn() -> MemoryPattern,
}

impl Aob {
    /// The pattern, ready to scan with.
    #[must_use]
    pub fn pattern(&self) -> MemoryPattern {
        (self.build)()
    }

    /// Number of bytes the pattern covers.
    #[must_use]
    pub fn size(&self) -> usize {
        self.pattern().size
    }

    /// Where the pattern matches in `region`. It has to match exactly once: the error says what
    /// was being looked for and which game build the pattern was written against, since the
    /// usual cause is a game update.
    pub fn find(&self, region: &MemoryRegion) -> anyhow::Result<usize> {
        let matches = self.find_all(region)?;
        match matches.len() {
            1 => Ok(matches[0]),
            0 => Err(self.error("no match")),
            n => Err(self.error(&format!("{n} matches, expected 1"))),
        }
    }

    /// Every place the pattern matches in `region` (possibly none).
    pub fn find_all(&self, region: &MemoryRegion) -> anyhow::Result<Vec<usize>> {
        region.scan_aob_all_matches(&self.pattern()).map_err(|e| self.error(&format!("the scan failed: {e}")))
    }

    /// An error about this pattern: what it is for, the build it was written against, and
    /// `problem`.
    #[must_use]
    pub fn error(&self, problem: &str) -> anyhow::Error {
        anyhow::anyhow!("Couldn't find {}: {problem} (pattern targets version {})", self.finds, self.version)
    }
}

// ---------------------------------------------------------------------------------------
// component_properties

#[rustfmt::skip]
pub const PROPERTY_PANEL_UPDATE: Aob = Aob {
    finds: "entry of the property panel's per-frame update (`FUN_1408cacf0`), which applies every property widget to its field",
    version: version::V1_15_27,
    build: || generate_aob_pattern![
        0x48, 0x89, 0x5c, 0x24, 0x08,             // MOV  [RSP+0x8],RBX
        0x48, 0x89, 0x6c, 0x24, 0x10,             // MOV  [RSP+0x10],RBP
        0x48, 0x89, 0x74, 0x24, 0x18,             // MOV  [RSP+0x18],RSI
        0x57, 0x41, 0x56, 0x41, 0x57,             // PUSH RDI, R14, R15
        0x48, 0x83, 0xec, 0x20,                   // SUB  RSP,0x20
        0x8b, 0x71, 0x18,                         // MOV  ESI,[RCX+0x18]   count
        0x49, 0x8b, 0xe9,                         // MOV  RBP,R9
        0x4d, 0x8b, 0xf0,                         // MOV  R14,R8
        0x4c, 0x8b, 0xfa,                         // MOV  R15,RDX
        0x48, 0x8b, 0xf9,                         // MOV  RDI,RCX
        0x33, 0xdb                                // XOR  EBX,EBX
    ],
};

#[rustfmt::skip]
pub const FORMAT_F32: Aob = Aob {
    finds: "entry of the float formatter `FUN_14017c240(mm_string*, f32, fmt)`, which prints a float into a game string",
    version: version::V1_15_27,
    build: || generate_aob_pattern![
        0x40, 0x53,                               // PUSH RBX
        0x48, 0x83, 0xec, 0x70,                   // SUB  RSP,0x70
        0x48, 0x8b, 0x05, _, _, _, _,             // MOV  RAX,[security_cookie]
        0x48, 0x33, 0xc4,                         // XOR  RAX,RSP
        0x48, 0x89, 0x44, 0x24, 0x60,             // MOV  [RSP+0x60],RAX
        0x0f, 0x57, 0xd2,                         // XORPS XMM2,XMM2
        0x49, 0x8b, 0xd0,                         // MOV  RDX,R8       fmt
        0xf3, 0x0f, 0x5a, 0xd1,                   // CVTSS2SD XMM2,XMM1
        0x48, 0x8b, 0xd9,                         // MOV  RBX,RCX      string
        0x48, 0x8d, 0x4c, 0x24, 0x20              // LEA  RCX,[RSP+0x20]
    ],
};

// ---------------------------------------------------------------------------------------
// editor_overlay

#[rustfmt::skip]
pub const EDITOR_CAMERA_UPDATE: Aob = Aob {
    finds: "entry of the vehicle editor's camera update (`FUN_140854540`), up to but not including the `CMP byte [RCX+0xe52]` that `EDITOR_CAMERA_SPEED` matches",
    version: version::V1_15_28,
    build: || generate_aob_pattern![
        0x48, 0x8b, 0xc4,                               // MOV    RAX,RSP
        0x48, 0x89, 0x58, 0x20,                         // MOV    [RAX+0x20],RBX
        0x55, 0x56, 0x57,                               // PUSH   RBP, RSI, RDI
        0x48, 0x8d, 0xa8, 0x68, 0xfe, 0xff, 0xff,       // LEA    RBP,[RAX-0x198]
        0x48, 0x81, 0xec, 0x80, 0x02, 0x00, 0x00,       // SUB    RSP,0x280
        0x0f, 0x29, 0x70, 0xd8,                         // MOVAPS [RAX-0x28],XMM6
        0x0f, 0x29, 0x78, 0xc8,                         // MOVAPS [RAX-0x38],XMM7
        0x44, 0x0f, 0x29, 0x40, 0xb8,                   // MOVAPS [RAX-0x48],XMM8
        0x44, 0x0f, 0x29, 0x48, 0xa8,                   // MOVAPS [RAX-0x58],XMM9
        0x44, 0x0f, 0x29, 0x50, 0x98,                   // MOVAPS [RAX-0x68],XMM10
        0x44, 0x0f, 0x29, 0x58, 0x88,                   // MOVAPS [RAX-0x78],XMM11
        0x44, 0x0f, 0x29, 0xa0, 0x78, 0xff, 0xff, 0xff, // MOVAPS [RAX-0x88],XMM12
        0x48, 0x8b, 0x05, _, _, _, _,                   // MOV    RAX,[security_cookie]
        0x48, 0x33, 0xc4,                               // XOR    RAX,RSP
        0x48, 0x89, 0x85, 0x00, 0x01, 0x00, 0x00,       // MOV    [RBP+0x100],RAX
        0x48, 0x8b, 0x81, _, _, _, _,                   // MOV    RAX,[RCX+0xe88] (0xe50 on 1.15.27)
        0x49, 0x8b, 0xf0,                               // MOV    RSI,R8
        0x48, 0x8b, 0xfa,                               // MOV    RDI,RDX
        0x48, 0x8b, 0xd9,                               // MOV    RBX,RCX
        0x83, 0x38, 0x01                                // CMP    dword ptr [RAX],0x1
    ],
};

// ---------------------------------------------------------------------------------------
// dev_mode

/// Written 2024-08-24, before the 1.12.2 update.
#[rustfmt::skip]
pub const DEV_ID_CHECK: Aob = Aob {
    finds: "the developer id comparison (`CMP [RAX+RDX*8],RSI; JZ`) that gates dev mode",
    version: version::V1_15_28,
    build: || generate_aob_pattern![
        // the lookup in the global id ring; 1.15.28 has the same CMP/JZ in the placement
        // support check, over a ring reached through registers instead
        0xf7, 0x35, _, _, _, _,       // DIV        dword ptr [ring capacity]
        0x48, 0x8b, 0x05, _, _, _, _, // MOV        RAX,qword ptr [ring data]
        0x48, 0x39, 0x34, 0xd0,       // CMP        qword ptr [RAX + RDX*0x8],RSI
        0x74, _                       // JZ         (the injection flips this, two bytes from the end)
    ],
};

// ---------------------------------------------------------------------------------------
// editor_camera_speed

/// Written 2024-08-14, before the 1.12.2 update.
#[rustfmt::skip]
pub const EDITOR_CAMERA_SPEED: Aob = Aob {
    finds: "the editor camera's speed selection, `xmm5 = editor->shift_down ? 0.2 : 1.0`",
    version: version::V1_15_28,
    build: || generate_aob_pattern![
        0x80, 0xb9, _, _, _, _, 0x00,             // CMP      byte ptr [RCX + shift_down (0xe52; 0xe1a on 1.15.27)],0x0
        0x74, 0x0a,                               // JZ       +0xA
        0xf3, 0x0f, 0x10, 0x2d, _, _, _, _,       // MOVSS    XMM5,dword ptr [FLOAT_XXX]    = 0.2
        0xeb, 0x08,                               // JMP      +0x8
        0xf3, 0x0f, 0x10, 0x2d, _, _, _, _        // MOVSS    XMM5,dword ptr [FLOAT_XXX]    = 1.0
    ],
};

// ---------------------------------------------------------------------------------------
// editor_destructor

#[rustfmt::skip]
pub const EDITOR_DESTRUCTOR: Aob = Aob {
    finds: "entry of `c_game_state_vehicle_editor`'s scalar deleting destructor (`FUN_140875210`, vtable slot 0; object size `0x9d30`)",
    version: version::V1_15_28,
    build: || generate_aob_pattern![
        0x48, 0x89, 0x5c, 0x24, 0x08,             // MOV  [RSP+0x8],RBX
        0x57,                                     // PUSH RDI
        0x48, 0x83, 0xec, 0x20,                   // SUB  RSP,0x20
        0x8b, 0xda,                               // MOV  EBX,EDX
        0x48, 0x8b, 0xf9,                         // MOV  RDI,RCX
        0xe8, _, _, _, _,                         // CALL ~c_game_state_vehicle_editor
        0xf6, 0xc3, 0x01,                         // TEST BL,1
        0x74, _,                                  // JZ
        0xba, 0x30, 0x9d, 0x00, 0x00              // MOV  EDX,0x9d30 (object size; 0x9cf8 on 1.15.27)
    ],
};

#[rustfmt::skip]
pub const EDITOR_UNLOAD: Aob = Aob {
    finds: "entry of `c_game_state_vehicle_editor`'s unload (`FUN_1407d2fe0`, vtable slot 2), which frees the editor's UI and resources",
    version: version::V1_15_27,
    build: || generate_aob_pattern![
        0x48, 0x89, 0x5c, 0x24, 0x10,             // MOV  [RSP+0x10],RBX
        0x48, 0x89, 0x6c, 0x24, 0x18,             // MOV  [RSP+0x18],RBP
        0x56, 0x57, 0x41, 0x56,                   // PUSH RSI,RDI,R14
        0x48, 0x83, 0xec, _,                      // SUB  RSP,<frame size>
        0x48, 0x8b, 0xd9,                         // MOV  RBX,RCX        (this)
        0x48, 0x81, 0xc1, _, _, _, _,             // ADD  RCX,0x3f8      (UI container)
        0xe8, _, _, _, _,                         // CALL FUN_1401e4070  (destroy every UI element)
        0x48, 0x8d, 0x93, _, _, _, _,             // LEA  RDX,[RBX+0xa18]
        0x48, 0x8b, 0x4b, 0x08,                   // MOV  RCX,[RBX+0x8]  (resource manager)
        0xe8, _, _, _, _,                         // CALL FUN_1402104f0  (release resource)
        0x48, 0x8d, 0x93, _, _, _, _,             // LEA  RDX,[RBX+0xa20]
        0x48, 0x8b, 0x4b, 0x08,                   // MOV  RCX,[RBX+0x8]
        0xe8, _, _, _, _                          // CALL FUN_1402104f0
    ],
};

#[rustfmt::skip]
pub const EDITOR_EXIT: Aob = Aob {
    finds: "entry of `c_game_state_vehicle_editor`'s exit (`FUN_1407d4000`, vtable slot 4), called when the game switches away from the editor",
    version: version::V1_15_27,
    build: || generate_aob_pattern![
        0x48, 0x89, 0x5c, 0x24, _,                // MOV  [RSP+0x10],RBX
        0x48, 0x89, 0x74, 0x24, _,                // MOV  [RSP+0x18],RSI
        0x57,                                     // PUSH RDI
        0x48, 0x83, 0xec, _,                      // SUB  RSP,<frame size>
        0x48, 0x8b, 0xf9,                         // MOV  RDI,RCX        (this)
        0x48, 0x81, 0xc1, _, _, _, _,             // ADD  RCX,0x2ac0
        0xe8, _, _, _, _,                         // CALL FUN_14089def0
        0x33, 0xf6,                               // XOR  ESI,ESI
        0x48, 0x8d, 0x8f, _, _, _, _,             // LEA  RCX,[RDI+0x370]
        0x89, 0xb7, _, _, _, _,                   // MOV  [RDI+0x2ad8],ESI
        0x89, 0x71, 0x18,                         // MOV  [RCX+0x18],ESI
        0xe8, _, _, _, _,                         // CALL FUN_14089e4b0
        0x39, 0xb7, _, _, _, _,                   // CMP  [RDI+0x1800],ESI
        0x74, _                                   // JZ
    ],
};

// ---------------------------------------------------------------------------------------
// editor_paint

#[rustfmt::skip]
pub const SET_PAINT_COLOR: Aob = Aob {
    finds: "entry of `FUN_140803910(editor, rgba, ..)`, which sets the editor's paint colour",
    version: version::V1_15_27,
    build: || generate_aob_pattern![
        0x89, 0x54, 0x24, 0x10,                   // MOV  [RSP+0x10],EDX
        0x57,                                     // PUSH RDI
        0x48, 0x83, 0xec, 0x20,                   // SUB  RSP,0x20
        0x89, 0x91, 0xb0, 0x08, 0x00, 0x00,       // MOV  [RCX+0x8b0],EDX   paint colour
        0x45, 0x0f, 0xb6, 0xd0,                   // MOVZX R10D,R8B
        0x89, 0x91, 0xb4, 0x08, 0x00, 0x00,       // MOV  [RCX+0x8b4],EDX
        0x48, 0x8b, 0xf9,                         // MOV  RDI,RCX
        0x45, 0x84, 0xc9,                         // TEST R9B,R9B
        0x74, 0x07,                               // JZ   +7
        0xc6, 0x81, _, _, 0x00, 0x00, 0x00,       // MOV  byte [RCX+0x156b],0
        0x48, 0x8b, 0x81, 0xa8, 0x08, 0x00, 0x00  // MOV  RAX,[RCX+0x8a8]   interface
    ],
};

// ---------------------------------------------------------------------------------------
// editor_placement

/// Written 2024-08-14, before the 1.12.2 update.
#[rustfmt::skip]
pub const PLACEMENT_SUPPORT_CHECK: Aob = Aob {
    finds: "entry of the function that decides whether a component placement has support (`FUN_140851a60`)",
    version: version::V1_15_28,
    build: || generate_aob_pattern![
        // since 1.15.28 it starts by checking the target body is still in the vehicle
        0x48, 0x89, 0x5c, 0x24, 0x18,             // MOV      qword ptr [RSP + 0x18],RBX
        0x55, 0x56, 0x57,                         // PUSH     RBP, RSI, RDI
        0x41, 0x56, 0x41, 0x57,                   // PUSH     R14, R15
        0x48, 0x81, 0xec, 0xb0, 0x00, 0x00, 0x00, // SUB      RSP,0xb0
        0x48, 0x8b, 0x05, _, _, _, _,             // MOV      RAX,[security_cookie]
        0x48, 0x33, 0xc4,                         // XOR      RAX,RSP
        0x48, 0x89, 0x84, 0x24, _, _, _, _,       // MOV      [RSP + 0xa8],RAX
        0x4c, 0x8b, 0x99, _, _, _, _,             // MOV      R11,qword ptr [RCX + 0x1400]  (editor->vehicle)
        0x4d, 0x8b, 0xf9                          // MOV      R15,R9
    ],
};

/// Written 2024-08-14, before the 1.12.2 update.
#[rustfmt::skip]
pub const MERGE_CHECK: Aob = Aob {
    finds: "entry of the function that decides whether a merge is valid",
    version: version::UNKNOWN,
    build: || generate_aob_pattern![
        0x48, 0x8b, 0xc4,                        // MOV        RAX,RSP
        0x4c, 0x89, 0x40, 0x18,                  // MOV        qword ptr [RAX + local_res18],R8
        0x48, 0x89, 0x50, 0x10,                  // MOV        qword ptr [RAX + local_res10],RDX
        0x48, 0x89, 0x48, 0x08,                  // MOV        qword ptr [RAX + local_res8],RCX
        0x55,                                    // PUSH       RBP
        0x56,                                    // PUSH       RSI
        0x57,                                    // PUSH       RDI
        0x41, 0x54,                              // PUSH       R12
        0x48, 0x81, 0xec, 0xf8, 0x00, 0x00, 0x00 // SUB        RSP,0xf8
    ],
};

// ---------------------------------------------------------------------------------------
// editor_show_hidden

#[rustfmt::skip]
pub const HIDDEN_COMPONENT_CHECK_1: Aob = Aob {
    finds: "the first test of a component definition's hidden flag (`0x20000000`), with the `JA` it guards",
    version: version::V1_15_1,
    build: || generate_aob_pattern![
        0x48, 0xa9, 0x00, 0x00, 0x00, 0x20, // TEST       RAX,0x20000000
        0x77, 0x67                          // JA
    ],
};

#[rustfmt::skip]
pub const HIDDEN_COMPONENT_CHECK_2: Aob = Aob {
    finds: "the second test of a component definition's hidden flag (`0x20000000`), with the load of the flags from `[RSI+0x2b8]`",
    version: version::V1_15_1,
    build: || generate_aob_pattern![
        0x48, 0x8b, 0x86, 0xb8, 0x02, 0x00, 0x00, // MOV        RAX,dword ptr [RSI + 0x2b8]
        0x48, 0xa9, 0x00, 0x00, 0x00, 0x20        // TEST       RAX,0x20000000
    ],
};

// ---------------------------------------------------------------------------------------
// fast_loading_animations

#[rustfmt::skip]
pub const MENU_FADE_STEP: Aob = Aob {
    finds: "the main menu's fade step (`menu_state.fade_cur++`), with the two instructions before it to make room for a patch",
    version: version::V1_15_28,
    build: || generate_aob_pattern![
        0x49, 0x8B, 0xD7,                        // MOV    RDX,R15 (unimportant) on 1.13.1+
        0xff, 0x90, 0xf0, 0x00, 0x00, 0x00,      // CALL   qword ptr [RAX + 0xf0] (unimportant)
        0x41, 0xff, 0x85, _, _, _, _             // INC    dword ptr [R13 + menu::off::MENU_FADE_CUR]
    ],
};

/// Written 2024-08-17, before the 1.12.2 update.
#[rustfmt::skip]
pub const LOADING_FINISH_CHECK: Aob = Aob {
    finds: "the `visual_progress == 1.0` comparison that makes loading wait for the progress bar's finish animation",
    version: version::UNKNOWN,
    build: || generate_aob_pattern![
        0x0f, 0x2e, 0xc6, // UCOMISS    XMM0,XMM6
        0x7a, 0x41,       // JP         +41
        0x75, 0x3f        // JNZ        +3f
    ],
};

// ---------------------------------------------------------------------------------------
// fast_file_lookup

#[rustfmt::skip]
pub const FILE_LIST_FIND: Aob = Aob {
    finds: "entry of `FUN_140254990(file_list, path)`, which finds a file browser's entry for a path",
    version: version::V1_15_27,
    build: || generate_aob_pattern![
        0x48, 0x89, 0x54, 0x24, 0x10,                   // MOV  [RSP+0x10],RDX
        0x48, 0x89, 0x4c, 0x24, 0x08,                   // MOV  [RSP+0x8],RCX
        0x55, 0x53, 0x56, 0x57,                         // PUSH RBP,RBX,RSI,RDI
        0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57, // PUSH R12,R13,R14,R15
        0x48, 0x8b, 0xec,                               // MOV  RBP,RSP
        0x48, 0x83, 0xec, _,                            // SUB  RSP,0x58
        0x4c, 0x8b, 0xea,                               // MOV  R13,RDX (path)
        0x4c, 0x8b, 0xc1,                               // MOV  R8,RCX (list)
        0x45, 0x33, 0xf6,                               // XOR  R14D,R14D
        0x41, 0x8b, 0xfe,                               // MOV  EDI,R14D
        0x44, 0x89, 0x75, _,                            // MOV  [RBP-0x38],R14D
        0x45, 0x8b, 0xe6,                               // MOV  R12D,R14D
        0x8b, 0x41, 0x68,                               // MOV  EAX,[RCX+0x68] (entry count)
        0x89, 0x45, _,                                  // MOV  [RBP+0x58],EAX
        0x44, 0x3b, 0xe0,                               // CMP  R12D,EAX
        0x0f, 0x84, _, _, _, _,                         // JZ   not found
        0x41, 0x8b, 0x40, 0x64,                         // MOV  EAX,[R8+0x64] (start)
        0x41, 0x03, 0xc4,                               // ADD  EAX,R12D
        0x33, 0xd2,                                     // XOR  EDX,EDX
        0x41, 0xf7, 0x70, 0x60,                         // DIV  dword [R8+0x60] (cap)
        0x49, 0x8b, 0x40, 0x58,                         // MOV  RAX,[R8+0x58] (data)
        0x48, 0x8b, 0x34, 0xd0                          // MOV  RSI,[RAX+RDX*8] (entry)
    ],
};

// ---------------------------------------------------------------------------------------
// fast_path_strings

#[rustfmt::skip]
pub const PATH_TO_UTF8: Aob = Aob {
    finds: "entry of `FUN_14017b6b0(out, path)`, which converts a `std::filesystem::path` to a UTF-8 string",
    version: version::V1_15_27,
    build: || generate_aob_pattern![
        0x48, 0x89, 0x5c, 0x24, 0x18,                   // MOV  [RSP+0x18],RBX
        0x48, 0x89, 0x74, 0x24, 0x20,                   // MOV  [RSP+0x20],RSI
        0x55, 0x57,                                     // PUSH RBP,RDI
        0x41, 0x54, 0x41, 0x56, 0x41, 0x57,             // PUSH R12,R14,R15
        0x48, 0x8d, 0x6c, 0x24, _,                      // LEA  RBP,[RSP-0x37]
        0x48, 0x81, 0xec, _, _, _, _,                   // SUB  RSP,0xf0
        0x48, 0x8b, 0x05, _, _, _, _,                   // MOV  RAX,[security cookie]
        0x48, 0x33, 0xc4,                               // XOR  RAX,RSP
        0x48, 0x89, 0x45, _,                            // MOV  [RBP+0x27],RAX
        0x48, 0x8b, 0xfa,                               // MOV  RDI,RDX (path)
        0x4c, 0x8b, 0xf9,                               // MOV  R15,RCX (out)
        0x48, 0x89, 0x54, 0x24, _,                      // MOV  [RSP+0x38],RDX
        0x45, 0x33, 0xe4,                               // XOR  R12D,R12D
        0x44, 0x89, 0x64, 0x24, _,                      // MOV  [RSP+0x30],R12D
        0x48, 0x8d, 0x4d, _,                            // LEA  RCX,[RBP-0x59] (the converter)
        0xe8, _, _, _, _,                               // CALL FUN_1408dc050 (wstring_convert constructor)
        0x90,                                           // NOP
        0x4c, 0x8b, 0xc7,                               // MOV  R8,RDI
        0x48, 0x83, 0x7f, 0x18, 0x08,                   // CMP  qword [RDI+0x18],8 (capacity: in place?)
        0x72, 0x03,                                     // JB   +3
        0x4c, 0x8b, 0x07,                               // MOV  R8,[RDI]
        0x48, 0x8b, 0x47, 0x10,                         // MOV  RAX,[RDI+0x10] (size)
        0x4d, 0x8d, 0x0c, 0x40                          // LEA  R9,[R8+RAX*2]
    ],
};

// ---------------------------------------------------------------------------------------
// fast_sorted_insert

#[rustfmt::skip]
pub const SORTED_RING_INSERT: Aob = Aob {
    finds: "entry of `FUN_1408bce20(ring, value)`, which inserts a `u64` into a sorted ring unless it is already there",
    version: version::V1_15_27,
    build: || generate_aob_pattern![
        0x48, 0x89, 0x5c, 0x24, 0x08,                   // MOV  [RSP+0x8],RBX
        0x48, 0x89, 0x6c, 0x24, 0x10,                   // MOV  [RSP+0x10],RBP
        0x48, 0x89, 0x74, 0x24, 0x18,                   // MOV  [RSP+0x18],RSI
        0x48, 0x89, 0x7c, 0x24, 0x20,                   // MOV  [RSP+0x20],RDI
        0x41, 0x56,                                     // PUSH R14
        0x48, 0x83, 0xec, 0x20,                         // SUB  RSP,0x20
        0x44, 0x8b, 0x59, 0x10,                         // MOV  R11D,[RCX+0x10] (count)
        0x48, 0x8b, 0xfa,                               // MOV  RDI,RDX (value)
        0x48, 0x8b, 0xd9,                               // MOV  RBX,RCX (ring)
        0x45, 0x85, 0xdb,                               // TEST R11D,R11D
        0x74, _,                                        // JZ   past the search
        0x8b, 0x71, 0x0c,                               // MOV  ESI,[RCX+0xc] (start)
        0x45, 0x8d, 0x53, 0xff,                         // LEA  R10D,[R11-1]
        0x8b, 0x69, 0x08,                               // MOV  EBP,[RCX+0x8] (cap)
        0x45, 0x33, 0xc9,                               // XOR  R9D,R9D
        0x4c, 0x8b, 0x31,                               // MOV  R14,[RCX] (data)
        _, _, _, _, _, _, _,                            // NOP  (alignment)
        0x33, 0xd2,                                     // XOR  EDX,EDX
        0x43, 0x8d, 0x0c, 0x0a,                         // LEA  ECX,[R10+R9]
        0xd1, 0xe9,                                     // SHR  ECX,1
        0x8d, 0x04, 0x0e,                               // LEA  EAX,[RSI+RCX]
        0xf7, 0xf5,                                     // DIV  EBP
        0x49, 0x3b, 0x3c, 0xd6                          // CMP  RDI,[R14+RDX*8] (8 byte elements)
    ],
};

// ---------------------------------------------------------------------------------------
// vehicle_file

#[rustfmt::skip]
pub const LOAD_MENU_SELECTED_ENTRY: Aob = Aob {
    finds: "entry of `FUN_1406252d0(load_menu)`, which returns the entry selected in the editor's load menu",
    version: version::V1_15_27,
    build: || generate_aob_pattern![
        0x8b, 0x81, 0xe0, 0x00, 0x00, 0x00,             // MOV  EAX,[RCX+0xe0] (which list is shown)
        0x83, 0xf8, 0x01,                               // CMP  EAX,1
        0x75, 0x16,                                     // JNZ  +0x16
        0x48, 0x8b, 0x81, 0x98, 0x00, 0x00, 0x00,       // MOV  RAX,[RCX+0x98]
        0x48, 0x8b, 0x80, 0xa0, 0x00, 0x00, 0x00,       // MOV  RAX,[RAX+0xa0]
        0x48, 0x8b, 0x80, 0xa0, 0x00, 0x00, 0x00,       // MOV  RAX,[RAX+0xa0]
        0xc3,                                           // RET
        0x83, 0xf8, 0x02,                               // CMP  EAX,2
        0x75, 0x16,                                     // JNZ  +0x16
        0x48, 0x8b, 0x81, 0xa0, 0x00, 0x00, 0x00        // MOV  RAX,[RCX+0xa0]
    ],
};

/// The vehicle-to-XML writer (`FUN_140525e20(vehicle, scene+0x6568, scene+0xbb888, &text)`), what
/// the workbench's export and save write files with. See `vehicle_xml`.
#[rustfmt::skip]
pub const VEHICLE_TO_XML: Aob = Aob {
    finds: "entry of the vehicle-to-XML writer (`FUN_140525e20`)",
    version: version::V1_15_33,
    build: || generate_aob_pattern![
        0x48, 0x89, 0x5c, 0x24, 0x08,                   // MOV    [RSP+0x8],RBX
        0x48, 0x89, 0x74, 0x24, 0x18,                   // MOV    [RSP+0x18],RSI
        0x48, 0x89, 0x7c, 0x24, 0x20,                   // MOV    [RSP+0x20],RDI
        0x55,                                           // PUSH   RBP
        0x48, 0x8b, 0xec,                               // MOV    RBP,RSP
        0x48, 0x83, 0xec, _,                            // SUB    RSP,0x70
        0x49, 0x8b, 0xf9,                               // MOV    RDI,R9 (&text)
        0x48, 0x8b, 0xd9,                               // MOV    RBX,RCX (vehicle)
        0x4c, 0x89, 0x45, _,                            // MOV    [RBP-0x40],R8
        0x48, 0x89, 0x55, _,                            // MOV    [RBP-0x38],RDX
        0xc7, 0x45, _, 0x01, 0x00, 0x00, 0x00,          // MOV    dword [RBP-0x30],1
        0x33, 0xf6                                      // XOR    ESI,ESI
    ],
};

/// The game's `free` for its aligned allocations (`FUN_140a679c8`): frees the block whose
/// pointer is stored just before the data.
#[rustfmt::skip]
pub const GAME_ALIGNED_FREE: Aob = Aob {
    finds: "the game's aligned `free` (`FUN_140a679c8`)",
    version: version::V1_15_33,
    build: || generate_aob_pattern![
        0x48, 0x83, 0xec, 0x28,                         // SUB    RSP,0x28
        0x48, 0x85, 0xc9,                               // TEST   RCX,RCX
        0x74, 0x0d,                                     // JZ     (return)
        0x48, 0x83, 0xe1, 0xf8,                         // AND    RCX,-8
        0x48, 0x8b, 0x49, 0xf8,                         // MOV    RCX,[RCX-8]
        0xe8, _, _, _, _,                               // CALL   free
        0x48, 0x83, 0xc4, 0x28,                         // ADD    RSP,0x28
        0xc3                                            // RET
    ],
};

// ---------------------------------------------------------------------------------------
// fast_translations

#[rustfmt::skip]
pub const TRANSLATE: Aob = Aob {
    finds: "entry of the translation lookup `translate(out, key)` (`FUN_14026dc10`), through its `CALL get_table` and the table count check",
    version: version::V1_15_28,
    build: || generate_aob_pattern![
        0x48, 0x89, 0x5c, 0x24, 0x10, 0x48, 0x89, 0x6c, 0x24, 0x18,
        0x48, 0x89, 0x74, 0x24, 0x20, 0x48, 0x89, 0x4c, 0x24, 0x08, 0x57,
        0x48, 0x83, 0xec, 0x30,
        0x48, 0x8b, 0xf2, 0x48, 0x8b, 0xf9, 0x33, 0xed, 0x89, 0x6c, 0x24, 0x20, 0x8b, 0xdd,
        0xe8, _, _, _, _,                         // CALL get_table
        0x39, 0xa8, _, _, _, _                    // CMP [RAX+0xff70],EBP (count of translation::off::RING)
    ],
};

// ---------------------------------------------------------------------------------------
// fullscreen

/// Written 2024-08-21, before the 1.12.2 update.
#[rustfmt::skip]
pub const MINIMIZE_ON_FOCUS_LOSS: Aob = Aob {
    finds: "the `ShowWindow(hwnd, SW_MINIMIZE)` call made when the fullscreen window loses focus",
    version: version::UNKNOWN,
    build: || generate_aob_pattern![
        0x48, 0x8b, 0x8e, 0x48, 0x03, 0x00, 0x00, // MOV        RCX,qword ptr [RSI + 0x348]
        0xba, 0x06, 0x00, 0x00, 0x00,             // MOV        EDX,0x6
        0xff, 0x15, _, _, _, _                    // CALL       qword ptr [->USER32.DLL::ShowWindow]
    ],
};

/// Written 2024-08-21, before the 1.12.2 update.
#[rustfmt::skip]
pub const WINDOW_TOPMOST_ARG: Aob = Aob {
    finds: "the `HWND_TOPMOST` argument of the fullscreen window's `SetWindowPos` call",
    version: version::UNKNOWN,
    build: || generate_aob_pattern![
        0x8b, _, 0xe0,                        // MOV        param_1,dword ptr [RBP + local_54[12]]
        0x48, 0xc7, _, 0xff, 0xff, 0xff, 0xff // MOV        param_2,-0x1   (HWND_TOPMOST)
    ],
};

/// Written 2024-08-23, before the 1.12.2 update.
#[rustfmt::skip]
pub const FULLSCREEN_WINDOW_STYLE: Aob = Aob {
    finds: "the window style (`0x86000000`, includes `WS_POPUP`) loaded for the fullscreen window's `SetWindowLongW` call",
    version: version::UNKNOWN,
    build: || generate_aob_pattern![
        _, 0x83, _, _, _,            // CMP (unimportant)
        0x74, _,                     // JZ (unimportant)
        0xbb, 0x00, 0x00, 0x00, 0x86 // MOV        EBX,10000110000000000000000000000000b
    ],
};

// ---------------------------------------------------------------------------------------
// lazy_thumbnails

#[rustfmt::skip]
pub const THUMBNAIL_SET_PREVIEW: Aob = Aob {
    finds: "entry of `c_ui_element_file_thumbnail::set_preview(this, ctx, path, mode)`",
    version: version::V1_15_27,
    build: || generate_aob_pattern![
        0x48, 0x89, 0x5c, 0x24, 0x10, 0x48, 0x89, 0x6c, 0x24, 0x20,
        0x4c, 0x89, 0x44, 0x24, 0x18, 0x56, 0x57, 0x41, 0x54, 0x41, 0x56, 0x41, 0x57,
        0x48, 0x81, 0xec, _, _, _, _,
        0x45, 0x8b, 0xf9, 0x4d, 0x8b, 0xf0, 0x48, 0x8b, 0xea, 0x48, 0x8b, 0xf1,
        0x41, 0x8b, 0x50, 0x0c,
        0x48, 0x81, 0xc1, 0xf8, 0x00, 0x00, 0x00   // ADD RCX,0xf8 (preview path)
    ],
};

#[rustfmt::skip]
pub const IMAGE_INIT: Aob = Aob {
    finds: "entry of `c_ui_element_image::init(this, ctx)`, which returns early if any texture is set",
    version: version::V1_15_27,
    build: || generate_aob_pattern![
        0x48, 0x89, 0x5c, 0x24, 0x10, 0x55, 0x56, 0x57,
        0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57,
        0x48, 0x8b, 0xec, 0x48, 0x83, 0xec, _,
        0x4c, 0x8b, 0xea, 0x48, 0x8b, 0xf9, 0x45, 0x33, 0xe4,
        0x44, 0x89, 0x65, _,
        0x4c, 0x39, 0x61, 0x70, 0x0f, 0x85, _, _, _, _,   // CMP [RCX+0x70],R12
        0x4c, 0x39, 0x61, 0x68, 0x0f, 0x85, _, _, _, _,   // CMP [RCX+0x68],R12
        0x4c, 0x39, 0x61, 0x78                            // CMP [RCX+0x78],R12
    ],
};

#[rustfmt::skip]
pub const IMAGE_DRAW: Aob = Aob {
    finds: "entry of `c_ui_element_image::draw(this, ctx, render, _, x, y)`",
    version: version::V1_15_27,
    build: || generate_aob_pattern![
        0x40, 0x55, 0x53, 0x56, 0x48, 0x8d, 0x6c, 0x24, _,
        0x48, 0x81, 0xec, _, _, _, _,
        0x48, 0x8b, 0x05, _, _, _, _, 0x48, 0x33, 0xc4, 0x48, 0x89, 0x45, _,
        0x48, 0x83, 0x79, 0x68, 0x00, 0x49, 0x8b, 0xf0, 0x48, 0x8b, 0xd9, 0x75, _,
        0x48, 0x83, 0x79, 0x70, 0x00, 0x75, _,
        0x48, 0x83, 0x79, 0x78, 0x00, 0x75, _,
        0x48, 0x83, 0x79, 0x60, 0x00
    ],
};

// ---------------------------------------------------------------------------------------
// map_lag

/// Written 2024-08-14, before the 1.12.2 update. Lengthened for 1.15.33, whose miniaudio has a
/// `Sleep(10)` too (`0x1401b8d44`, followed by `MOV RCX,[RDI+0xc38]`); the map screen's is
/// followed by its function's epilogue.
#[rustfmt::skip]
pub const MAP_SLEEP: Aob = Aob {
    finds: "the `Sleep(10)` call that slows the map screen down",
    version: version::V1_15_33,
    build: || generate_aob_pattern![
        0xB9, 0x0A, 0x00, 0x00, 0x00, // MOV        param_1,0xa (10)
        0xFF, 0x15, _, _, _, _,       // CALL       qword ptr [->KERNEL32.DLL::Sleep]
        0x48, 0x8B, 0x5C, 0x24, _,    // MOV        RBX,[RSP+0x40]  (the epilogue)
        0x48, 0x8B, 0x6C, 0x24, _     // MOV        RBP,[RSP+0x48]
    ],
};

// ---------------------------------------------------------------------------------------
// microcontroller_size

/// Written 2026-06-05, between the 1.15.8 and 1.15.19 updates.
#[rustfmt::skip]
pub const MICROCONTROLLER_EDITOR_UPDATE: Aob = Aob {
    finds: "entry of the microcontroller editor's per-frame update, `void update(this)`",
    version: version::UNKNOWN,
    build: || generate_aob_pattern![
        0x48, 0x89, 0x5c, 0x24, 0x08,       // MOV  [RSP+8],RBX
        0x48, 0x89, 0x74, 0x24, 0x10,       // MOV  [RSP+10],RSI
        0x48, 0x89, 0x7c, 0x24, 0x18,       // MOV  [RSP+18],RDI
        0x55, 0x41, 0x54, 0x41, 0x55,       // PUSH RBP,R12,R13
        0x41, 0x56, 0x41, 0x57,             // PUSH R14,R15
        0x48, 0x8b, 0xec,                   // MOV  RBP,RSP
        0x48, 0x83, 0xec, _,                // SUB  RSP,<frame size>
        0x4c, 0x8b, 0xf1,                   // MOV  R14,RCX        (this)
        0x33, 0xff,                         // XOR  EDI,EDI
        0x89, 0x7d, _,                      // MOV  [RBP-?],EDI
        0x48, 0x39, 0xb9, 0xb8, _, _, _     // CMP  [RCX+..B8],RDI (microprocessor obj)
    ],
};

#[rustfmt::skip]
pub const MICROCONTROLLER_DESIGNER_UPDATE: Aob = Aob {
    finds: "entry of the microcontroller node layout view's `designer::update(this, ctx, microprocessor)` (`FUN_14063e4c0`)",
    version: version::V1_15_27,
    build: || generate_aob_pattern![
        0x48, 0x89, 0x5c, 0x24, 0x18, 0x48, 0x89, 0x54, 0x24, 0x10,
        0x55, 0x56, 0x57, 0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57,
        0x48, 0x8b, 0xec, 0x48, 0x83, 0xec, _,
        0x49, 0x8b, 0xf8, 0x4c, 0x8b, 0xea, 0x4c, 0x8b, 0xf1,
        0x4c, 0x8b, 0x49, 0x70, 0x4d, 0x85, 0xc0, 0x74, _,
        0x41, 0x8b, 0x40, 0x40
    ],
};

#[rustfmt::skip]
pub const MICROCONTROLLER_NODE_DRAG: Aob = Aob {
    finds: "entry of `logic_node_button::on_drag(this, _, _, dx, dy)` (`FUN_14063d950`)",
    version: version::V1_15_27,
    build: || generate_aob_pattern![
        0x40, 0x53, 0x48, 0x83, 0xec, 0x20,
        0x80, 0x79, 0x1e, 0x00,                   // CMP  byte [RCX+0x1e],0
        0x48, 0x8b, 0xd9,
        0x0f, 0x84, _, _, _, _,
        0x48, 0x89, 0x7c, 0x24, 0x30,
        0x48, 0x8b, 0xb9, 0x90, 0x00, 0x00, 0x00, // MOV  RDI,[RCX+0x90] (node)
        0x48, 0x85, 0xff,
        0x0f, 0x84, _, _, _, _,
        0xf3, 0x0f, 0x10, 0x4c, 0x24, 0x50,       // MOVSS XMM1,[RSP+0x50] (dy)
        0x0f, 0x28, 0xd3,
        0xf3, 0x0f, 0x58, 0x91, 0x80, 0x00, 0x00, 0x00
    ],
};

// ---------------------------------------------------------------------------------------
// multithreaded_loading

#[rustfmt::skip]
pub const LOAD_ROM: Aob = Aob {
    finds: "entry of `load_rom`, which loads the game's assets while a world loads",
    version: version::V1_15_1,
    build: || generate_aob_pattern![
        0x40, 0x55,                              // PUSH       RBP
        _,                                       // PUSH       _
        _,                                       // PUSH       _
        _,                                       // PUSH       _
        _, _,                                    // PUSH       _
        _, _,                                    // PUSH       _
        _, _,                                    // PUSH       _
        _, _,                                    // PUSH       _
        _, 0x8d, 0x6c, _, 0xe1,                  // LEA        RBP,[RSP + -0x1f]
        0x48, 0x81, 0xec, 0xf8, 0x00, 0x00, 0x00 // SUB        RSP,0xf8
    ],
};

#[rustfmt::skip]
pub const LOAD_SAVE: Aob = Aob {
    finds: "entry of `load_save` (`FUN_1407a1c20`), which runs later in world loading than `load_rom`",
    version: version::V1_15_28,
    build: || generate_aob_pattern![
        _, 0x89, 0x5c, _, 0x20,                           // MOV        qword ptr [RSP + 0x20],RBX
        _, 0x89, 0x44, _, 0x18,                           // MOV        qword ptr [RSP + 0x18],R8  (since 1.15.28)
        _, 0x89, 0x54, _, 0x10,                           // MOV        qword ptr [RSP + 0x10],RDX
        _,                                                // PUSH       _
        _,                                                // PUSH       _
        _,                                                // PUSH       _
        _, _,                                             // PUSH       _
        _, _,                                             // PUSH       _
        _, _,                                             // PUSH       _
        _, _,                                             // PUSH       _
        _, 0x8d, 0x6c, _, 0xe1,                           // LEA        RBP,[RSP + -0x1f]
        0x48, 0x81, 0xec, 0xa0, 0x00, 0x00, 0x00          // SUB        RSP,0xa0 on 1.12.7
    ],
};

// ---------------------------------------------------------------------------------------
// paint_copy

#[rustfmt::skip]
pub const EDITOR_UPDATE: Aob = Aob {
    finds: "entry of `c_game_state_vehicle_editor`'s per-frame update (`FUN_1407d6740`, vtable slot 6)",
    version: version::V1_15_27,
    build: || generate_aob_pattern![
        0x48, 0x8b, 0xc4,                               // MOV  RAX,RSP
        0x55, 0x53, 0x56, 0x57,                         // PUSH RBP,RBX,RSI,RDI
        0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57, // PUSH R12..R15
        0x48, 0x8d, 0xa8, 0x68, 0xf5, 0xff, 0xff,       // LEA  RBP,[RAX-0xa98]
        0x48, 0x81, 0xec, 0x58, 0x0b, 0x00, 0x00        // SUB  RSP,0xb58
    ],
};

#[rustfmt::skip]
pub const REBUILD_BODY_MESHES: Aob = Aob {
    finds: "entry of `FUN_1404bde40(vehicle, ctx, flag)`, which rebuilds the mesh of every body in a vehicle",
    version: version::V1_15_27,
    build: || generate_aob_pattern![
        0x44, 0x88, 0x44, 0x24, 0x18,             // MOV  [RSP+0x18],R8B
        0x48, 0x89, 0x54, 0x24, 0x10,             // MOV  [RSP+0x10],RDX
        0x48, 0x89, 0x4c, 0x24, 0x08,             // MOV  [RSP+0x8],RCX
        0x55, 0x53, 0x56, 0x57, 0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57,
        0x48, 0x8b, 0xec,                         // MOV  RBP,RSP
        0x48, 0x83, 0xec, 0x68,                   // SUB  RSP,0x68
        0x41, 0x0f, 0xb6, 0xf0,                   // MOVZX ESI,R8B
        0x48, 0x8b, 0xfa,                         // MOV  RDI,RDX
        0x4c, 0x8b, 0xc1                          // MOV  R8,RCX
    ],
};

// ---------------------------------------------------------------------------------------
// fast_node_merge

#[rustfmt::skip]
pub const MERGE_CLOSE_NODES: Aob = Aob {
    finds: "entry of `FUN_140293340(nodes)`, which `load_save` runs to merge graph nodes that are close together (it compares every pair)",
    version: version::V1_15_27,
    build: || generate_aob_pattern![
        0x48, 0x89, 0x5c, 0x24, 0x18,                   // MOV  [RSP+0x18],RBX
        0x55, 0x56, 0x57,                               // PUSH RBP,RSI,RDI
        0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57, // PUSH R12..R15
        0x48, 0x83, 0xec, 0x30,                         // SUB  RSP,0x30
        0x0f, 0x29, 0x74, 0x24, 0x20,                   // MOVAPS [RSP+0x20],XMM6
        0x48, 0x8b, 0xf1,                               // MOV  RSI,RCX (the ring of nodes)
        0xe8, _, _, _, _,                               // CALL FUN_140174d60
        0x45, 0x33, 0xed,                               // XOR  R13D,R13D
        0x45, 0x8b, 0xfd,                               // MOV  R15D,R13D
        0x8b, 0x46, 0x10,                               // MOV  EAX,[RSI+0x10] (count)
        0x85, 0xc0,                                     // TEST EAX,EAX
        0x0f, 0x84, _, _, _, _,                         // JZ   end
        0x44, 0x8b, 0xd8,                               // MOV  R11D,EAX
        0xf3, 0x0f, 0x10, 0x35, _, _, _, _              // MOVSS XMM6,[merge distance squared]
    ],
};

// ---------------------------------------------------------------------------------------
// profiler (CRT_FSOPEN is shared with missing_files, through crt_fsopen)

#[rustfmt::skip]
pub const EDITOR_ENTER: Aob = Aob {
    finds: "entry of `c_game_state_vehicle_editor::enter(this, game, _, world)` (`FUN_140833e60`, vtable `+0x18`)",
    version: version::V1_15_28,
    build: || generate_aob_pattern![
        0x48, 0x8b, 0xc4, 0x48, 0x89, 0x58, 0x18,
        0x55, 0x56, 0x57, 0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57,
        0x48, 0x8d, 0x6c, 0x24, _,
        0x48, 0x81, 0xec, _, _, _, _,
        0x0f, 0x29, 0x70, 0xb8, 0x0f, 0x29, 0x78, 0xa8,
        0x44, 0x0f, 0x29, 0x40, 0x98, 0x44, 0x0f, 0x29, 0x48, 0x88,
        0x44, 0x0f, 0x29, 0x90, 0x78, 0xff, 0xff, 0xff,
        0x48, 0x8b, 0x05, _, _, _, _, 0x48, 0x33, 0xc4, 0x48, 0x89, 0x45, _,
        0x4d, 0x8b, _, 0x4c, 0x89, 0x4c, 0x24, 0x38  // MOV R15,R9 (R14 on 1.15.27); MOV [RSP+0x38],R9
    ],
};

#[rustfmt::skip]
pub const TRANSITION_UPDATE: Aob = Aob {
    finds: "entry of `c_application_transition`'s per-frame update (`FUN_1402dde30`, vtable slot 5), which runs the loading screen",
    version: version::V1_15_28,
    build: || generate_aob_pattern![
        0x40, 0x55, 0x53, 0x56, 0x57,                   // PUSH RBP,RBX,RSI,RDI
        0x41, 0x55, 0x41, 0x56, 0x41, 0x57,             // PUSH R13,R14,R15
        0x48, 0x8b, 0xec,                               // MOV  RBP,RSP
        0x48, 0x83, 0xec, _,                            // SUB  RSP,0x70
        0x0f, 0x29, 0x74, 0x24, _,                      // MOVAPS [RSP+0x60],XMM6
        0x48, 0x8b, 0x05, _, _, _, _,                   // MOV  RAX,[security cookie]
        0x48, 0x33, 0xc4,                               // XOR  RAX,RSP
        0x48, 0x89, 0x45, _,                            // MOV  [RBP-0x18],RAX
        0x49, 0x8b, 0xd8,                               // MOV  RBX,R8  (the application)
        0x48, 0x8b, 0xf9,                               // MOV  RDI,RCX (the transition)
        0x48, 0x81, 0xc1, _, _, _, _,                   // ADD  RCX,0x568
        0xe8, _, _, _, _                                // CALL FUN_140242300
        // (1.15.28 added a call here before the pending-transition check)
    ],
};

#[rustfmt::skip]
pub const CRT_FSOPEN: Aob = Aob {
    finds: "entry of the C runtime's `_fsopen(name, mode, share)` (`FUN_1409afab8`), which every `fopen` goes through",
    version: version::V1_15_27,
    build: || generate_aob_pattern![
        0x48, 0x89, 0x5c, 0x24, 0x10,                   // MOV  [RSP+0x10],RBX
        0x48, 0x89, 0x74, 0x24, 0x18,                   // MOV  [RSP+0x18],RSI
        0x57,                                           // PUSH RDI
        0x48, 0x83, 0xec, 0x30,                         // SUB  RSP,0x30
        0x41, 0x8b, 0xf0,                               // MOV  ESI,R8D (share)
        0x48, 0x8b, 0xda,                               // MOV  RBX,RDX (mode)
        0x48, 0x8b, 0xf9,                               // MOV  RDI,RCX (name)
        0x48, 0x85, 0xc9,                               // TEST RCX,RCX
        0x75, 0x22,                                     // JNZ  +0x22
        0xe8, _, _, _, _,                               // CALL _errno
        0xc7, 0x00, 0x16, 0x00, 0x00, 0x00,             // MOV  dword ptr [RAX],EINVAL
        0xe8, _, _, _, _,                               // CALL _invalid_parameter_noinfo
        0x33, 0xc0,                                     // XOR  EAX,EAX
        _, _, _, _, _, _, _, _, _, _, _, _, _, _, _, _, // epilogue (restore RBX, RSI; ADD RSP; POP RDI; RET)
        0x48, 0x85, 0xdb,                               // TEST RBX,RBX
        0x74, 0xd9,                                     // JZ   -0x27
        0x80, 0x3a, 0x00,                               // CMP  byte ptr [RDX],0 (the `char` version; `_wfsopen` compares words)
        0x74, 0xd4,                                     // JZ   -0x2c
        0x80, 0x39, 0x00                                // CMP  byte ptr [RCX],0
    ],
};

// ---------------------------------------------------------------------------------------
// property_editor

/// Written 2026-06-19, between the 1.15.8 and 1.15.19 updates.
#[rustfmt::skip]
pub const PROPERTY_WRITE: Aob = Aob {
    finds: "the component property write `movss [rax],xmm2` (RAX = property address) and the `add rsp,0x30` after it",
    version: version::UNKNOWN,
    build: || generate_aob_pattern![
        0xf3, 0x0f, 0x11, 0x10, // MOVSS [RAX],XMM2
        0x48, 0x83, 0xc4, 0x30  // ADD   RSP,0x30
    ],
};

// ---------------------------------------------------------------------------------------
// scroll_list_culling

#[rustfmt::skip]
pub const SCROLL_CONTAINER_DRAW: Aob = Aob {
    finds: "the shared prologue of `c_ui_element_scroll_container`'s two draw passes (vtable `+0x20` and `+0x28`); matches twice",
    version: version::V1_15_27,
    build: || generate_aob_pattern![
        0x48, 0x89, 0x5c, 0x24, 0x08,             // MOV  [RSP+8],RBX
        0x48, 0x89, 0x6c, 0x24, 0x10,             // MOV  [RSP+10],RBP
        0x48, 0x89, 0x74, 0x24, 0x18,             // MOV  [RSP+18],RSI
        0x57,                                     // PUSH RDI
        0x48, 0x83, 0xec, 0x50,                   // SUB  RSP,0x50
        0xf3, 0x0f, 0x10, 0x41, 0x14,             // MOVSS XMM0,[RCX+0x14]  (height)
        0x48, 0x8b, 0xe9,                         // MOV  RBP,RCX
        0xf3, 0x0f, 0x10, 0x59, 0x10,             // MOVSS XMM3,[RCX+0x10]  (width)
        0x49, 0x8b, 0xd9,                         // MOV  RBX,R9
        0x0f, 0x29, 0x74, 0x24, 0x40,             // MOVAPS [RSP+0x40],XMM6
        0x48, 0x8b, 0xca,                         // MOV  RCX,RDX
        0xf3, 0x0f, 0x10, 0xb4, 0x24, 0x80, 0x00, 0x00, 0x00 // MOVSS XMM6,[RSP+0x80] (x)
    ],
};

// ---------------------------------------------------------------------------------------
// mirror_fix

#[rustfmt::skip]
pub const SELECTION_FLIP: Aob = Aob {
    finds: "entry of the selection tool's flip (`FUN_140809170(editor, axis)`)",
    version: version::V1_15_27,
    build: || generate_aob_pattern![
        0x48, 0x8b, 0xc4,                               // MOV    RAX,RSP
        0x48, 0x89, 0x58, 0x10,                         // MOV    qword ptr [RAX + 0x10],RBX
        0x48, 0x89, 0x70, 0x18,                         // MOV    qword ptr [RAX + 0x18],RSI
        0x48, 0x89, 0x78, 0x20,                         // MOV    qword ptr [RAX + 0x20],RDI
        0x55,                                           // PUSH   RBP
        0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57, // PUSH   R12,R13,R14,R15
        0x48, 0x8d, 0xa8, _, _, _, _,                   // LEA    RBP,[RAX + -0x138]
        0x48, 0x81, 0xec, _, _, _, _,                   // SUB    RSP,0x210
        0x0f, 0x29, 0x70, _,                            // MOVAPS [RAX + -0x38],XMM6
        0x0f, 0x29, 0x78, _,                            // MOVAPS [RAX + -0x48],XMM7
        0x44, 0x0f, 0x29, 0x40, _,                      // MOVAPS [RAX + -0x58],XMM8
        0x44, 0x0f, 0x29, 0x48, _,                      // MOVAPS [RAX + -0x68],XMM9
        0x44, 0x0f, 0x29, 0x50, _,                      // MOVAPS [RAX + -0x78],XMM10
        0x44, 0x0f, 0x29, 0x98, _, _, _, _,             // MOVAPS [RAX + -0x88],XMM11
        0x44, 0x0f, 0x29, 0xa0, _, _, _, _,             // MOVAPS [RAX + -0x98],XMM12
        0x44, 0x0f, 0x29, 0xa8, _, _, _, _,             // MOVAPS [RAX + -0xa8],XMM13
        0x44, 0x0f, 0x29, 0xb0, _, _, _, _,             // MOVAPS [RAX + -0xb8],XMM14
        0x44, 0x0f, 0x29, 0xb8, _, _, _, _,             // MOVAPS [RAX + -0xc8],XMM15
        0x48, 0x8b, 0x05, _, _, _, _,                   // MOV    RAX,qword ptr [__security_cookie]
        0x48, 0x33, 0xc4,                               // XOR    RAX,RSP
        0x48, 0x89, 0x45, _,                            // MOV    qword ptr [RBP + 0x60],RAX
        0x89, 0x55, _,                                  // MOV    dword ptr [RBP + -0x78],EDX  (axis)
        0x48, 0x8b, 0xf9,                               // MOV    RDI,RCX                      (editor)
        0x48, 0x89, 0x4d, _,                            // MOV    qword ptr [RBP + -0x80],RCX
        0x45, 0x33, 0xf6,                               // XOR    R14D,R14D
        0x44, 0x89, 0xb1, _, _, _, _,                   // MOV    dword ptr [RCX + 0x13a8],R14D
        0x41, 0xb8, 0x01, 0x00, 0x00, 0x00,             // MOV    R8D,0x1
        0x41, 0xb9, 0xff, 0xff, 0xff, 0xff,             // MOV    R9D,-0x1
        0x85, 0xd2,                                     // TEST   EDX,EDX
        0x45, 0x0f, 0x44, 0xc1                          // CMOVZ  R8D,R9D     (sign for axis 0)
    ],
};

/// In the editor's place-on-click, the loop creating the symmetry copies:
/// `create_component(def, copy, ..)` and then the copy of the placement matrix into it. Since
/// 1.15.28 each copy is described by a record in R13.
#[rustfmt::skip]
pub const SYMMETRY_COPY_MATRIX: Aob = Aob {
    finds: "where the editor gives a symmetry copy the placement matrix",
    version: version::V1_15_28,
    build: || generate_aob_pattern![
        0x49, 0x8b, 0xd5,                               // MOV    RDX,R13                      (the copy's record)
        0x49, 0x8b, 0x4d, _,                            // MOV    RCX,qword ptr [R13 + 0x18]   (definition)
        0xe8, _, _, _, _,                               // CALL   create_component
        0x4c, 0x8b, 0xf0,                               // MOV    R14,RAX
        // the matrix copy, which the injection replaces (RSI = editor, RAX = component)
        0x0f, 0x10, 0x86, _, _, _, _,                   // MOVUPS XMM0,[RSI + 0x14d8]
        0x0f, 0x11, 0x40, _,                            // MOVUPS [RAX + 0x30],XMM0
        0x0f, 0x10, 0x8e, _, _, _, _,                   // MOVUPS XMM1,[RSI + 0x14e8]
        0x0f, 0x11, 0x48, _,                            // MOVUPS [RAX + 0x40],XMM1
        0x8b, 0x8e, _, _, _, _,                         // MOV    ECX,dword ptr [RSI + 0x14f8]
        0x89, 0x48, _                                   // MOV    dword ptr [RAX + 0x50],ECX
    ],
};

/// In the editor's `place_component(editor, def, group, pos)` (`FUN_1407fb680`), which places
/// a single click's component and then its symmetry copy (from `FUN_1407f6c10`): creating the
/// component, then the copy of the placement matrix into it.
#[rustfmt::skip]
pub const PLACE_COMPONENT_MATRIX: Aob = Aob {
    finds: "where the editor gives a placed component the placement matrix",
    version: version::V1_15_27,
    build: || generate_aob_pattern![
        0x48, 0x8b, 0xf1,                               // MOV    RSI,RCX                      (editor)
        0x49, 0x8b, 0x41, _,                            // MOV    RAX,qword ptr [R9 + 0x10]
        0x44, 0x8b, 0x80, _, _, _, _,                   // MOV    R8D,dword ptr [RAX + 0x147c]
        0x49, 0x8b, 0xd1,                               // MOV    RDX,R9                       (position)
        0x49, 0x8b, 0xca,                               // MOV    RCX,R10                      (definition)
        0xe8, _, _, _, _,                               // CALL   create_component
        0x48, 0x8b, 0xf8,                               // MOV    RDI,RAX
        // the matrix copy, which the injection replaces (RSI = editor, RAX = component)
        0x0f, 0x10, 0x86, _, _, _, _,                   // MOVUPS XMM0,[RSI + 0x14a0]
        0x0f, 0x11, 0x40, _,                            // MOVUPS [RAX + 0x30],XMM0
        0x0f, 0x10, 0x8e, _, _, _, _,                   // MOVUPS XMM1,[RSI + 0x14b0]
        0x0f, 0x11, 0x48, _,                            // MOVUPS [RAX + 0x40],XMM1
        0x8b, 0x96, _, _, _, _,                         // MOV    EDX,dword ptr [RSI + 0x14c0]
        0x89, 0x50, _                                   // MOV    dword ptr [RAX + 0x50],EDX
    ],
};

/// Entry of the symmetry copy's mirror bits, `FUN_1407fb850(editor, def)`: `def.mirror` XOR every
/// local axis with a non-zero entry along the symmetry axis.
#[rustfmt::skip]
pub const SYMMETRY_MIRROR_BITS: Aob = Aob {
    finds: "entry of the symmetry copy's mirror bits (`FUN_1407fb850`)",
    version: version::V1_15_27,
    build: || generate_aob_pattern![
        0x48, 0x89, 0x5c, 0x24, 0x08,                   // MOV    qword ptr [RSP + 0x8],RBX
        0x48, 0x89, 0x7c, 0x24, 0x10,                   // MOV    qword ptr [RSP + 0x10],RDI
        0x44, 0x8b, 0x81, _, _, _, _,                   // MOV    R8D,dword ptr [RCX + 0xe80]  (symmetry)
        0x45, 0x33, 0xd2,                               // XOR    R10D,R10D
        0x48, 0x8b, 0xfa,                               // MOV    RDI,RDX
        0x45, 0x8b, 0xda,                               // MOV    R11D,R10D
        0x41, 0x8b, 0xda,                               // MOV    EBX,R10D
        0x41, 0x83, 0xe8, 0x01,                         // SUB    R8D,0x1
        0x74, _,                                        // JZ     x
        0x41, 0x83, 0xe8, 0x01,                         // SUB    R8D,0x1
        0x74, _,                                        // JZ     y
        0x41, 0x83, 0xf8, 0x01,                         // CMP    R8D,0x1
        0x75, _,                                        // JNZ    off
        0x41, 0x8b, 0xd8,                               // MOV    EBX,R8D
        0xeb, _,                                        // JMP
        0x41, 0xba, 0x01, 0x00, 0x00, 0x00,             // MOV    R10D,0x1
        0xeb, _,                                        // JMP
        0x41, 0xbb, 0x01, 0x00, 0x00, 0x00              // MOV    R11D,0x1
    ],
};

/// Entry of `FUN_1407fb950(editor, def, group, pos, .., out)`, which works out where the symmetry
/// copy of a placement goes (and onto which body, from the copy's surfaces and the placement
/// matrix).
#[rustfmt::skip]
pub const SYMMETRY_COPY_POSITION: Aob = Aob {
    finds: "entry of the symmetry copy's position (`FUN_1407fb950`)",
    version: version::V1_15_27,
    build: || generate_aob_pattern![
        0x48, 0x8b, 0xc4,                               // MOV    RAX,RSP
        0x48, 0x89, 0x58, 0x10,                         // MOV    qword ptr [RAX + 0x10],RBX
        0x55, 0x56, 0x57,                               // PUSH   RBP,RSI,RDI
        0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57, // PUSH   R12,R13,R14,R15
        0x48, 0x81, 0xec, _, _, _, _,                   // SUB    RSP,0x120
        0x41, 0x8b, 0x29,                               // MOV    EBP,dword ptr [R9]
        0x4c, 0x8b, 0xea,                               // MOV    R13,RDX
        0x45, 0x8b, 0x79, 0x04,                         // MOV    R15D,dword ptr [R9 + 0x4]
        0x45, 0x8b, 0x61, 0x08,                         // MOV    R12D,dword ptr [R9 + 0x8]
        0x49, 0x8b, 0x59, 0x10,                         // MOV    RBX,qword ptr [R9 + 0x10]
        0x4c, 0x8b, 0xb4, 0x24, _, _, _, _,             // MOV    R14,qword ptr [RSP + 0x188]
        0x48, 0x81, 0xc3, _, _, _, _,                   // ADD    RBX,0x2c8
        0x0f, 0x29, 0x70, _,                            // MOVAPS [RAX + -0x48],XMM6
        0x0f, 0x57, 0xf6,                               // XORPS  XMM6,XMM6
        0x0f, 0x29, 0x78, _,                            // MOVAPS [RAX + -0x58],XMM7
        0x0f, 0x57, 0xff                                // XORPS  XMM7,XMM7
    ],
};

/// Entry of `FUN_1407ed9e0(editor, .., .., vehicle_tf, pos, def, group, flag)`, which draws a
/// placement preview's outline (for the placement itself and for its symmetry copy) with the
/// placement matrices.
#[rustfmt::skip]
pub const PLACEMENT_OUTLINE: Aob = Aob {
    finds: "entry of the placement preview's outline (`FUN_1407ed9e0`)",
    version: version::V1_15_27,
    build: || generate_aob_pattern![
        0x4c, 0x8b, 0xdc,                               // MOV    R11,RSP
        0x55,                                           // PUSH   RBP
        0x41, 0x56,                                     // PUSH   R14
        0x49, 0x8d, 0xab, _, _, _, _,                   // LEA    RBP,[R11 + -0x108]
        0x48, 0x81, 0xec, _, _, _, _,                   // SUB    RSP,0x1f8
        0x48, 0x8b, 0x05, _, _, _, _,                   // MOV    RAX,qword ptr [__security_cookie]
        0x48, 0x33, 0xc4,                               // XOR    RAX,RSP
        0x48, 0x89, 0x85, _, _, _, _,                   // MOV    qword ptr [RBP + 0x88],RAX
        0x4c, 0x8b, 0xb5, _, _, _, _,                   // MOV    R14,qword ptr [RBP + 0x140]
        0x49, 0x89, 0x5b, _,                            // MOV    qword ptr [R11 + -0x18],RBX
        0x48, 0x8b, 0x9d, _, _, _, _,                   // MOV    RBX,qword ptr [RBP + 0x130]
        0x49, 0x89, 0x73, _,                            // MOV    qword ptr [R11 + -0x20],RSI
        0x48, 0x8b, 0xf1,                               // MOV    RSI,RCX
        0x49, 0x89, 0x7b, _,                            // MOV    qword ptr [R11 + -0x28],RDI
        0x4d, 0x89, 0x63, _                             // MOV    qword ptr [R11 + -0x30],R12
    ],
};

/// In the editor's placement preview (`FUN_1407e0530`), drawing the symmetry copy's mesh:
/// `draw_definition(def, ctx, list, transform, ..)` (`FUN_14031fdd0`) with the placement's
/// rotation, then the load of the "draw logic nodes" flag.
#[rustfmt::skip]
pub const SYMMETRY_PREVIEW_DRAW: Aob = Aob {
    finds: "where the editor draws the symmetry copy's preview",
    version: version::V1_15_27,
    build: || generate_aob_pattern![
        0x4c, 0x8d, 0x8d, _, _, _, _,                   // LEA    R9,[RBP + 0x780]             (transform, f64 4x4)
        0x4c, 0x8d, 0x85, _, _, _, _,                   // LEA    R8,[RBP + 0x350]
        0x48, 0x8b, 0x7d, _,                            // MOV    RDI,qword ptr [RBP + 0x40]
        0x48, 0x8d, 0x97, _, _, _, _,                   // LEA    RDX,[RDI + 0xe208]
        // replaced by the injection (RBX = definition, R14 = editor)
        0x48, 0x8b, 0xcb,                               // MOV    RCX,RBX
        0xe8, _, _, _, _,                               // CALL   draw_definition
        0x49, 0x8b, 0x86, _, _, _, _,                   // MOV    RAX,qword ptr [R14 + 0xe28]
        // ..
        0x80, 0x38, 0x00                                // CMP    byte ptr [RAX],0x0
    ],
};

/// Bytes of [`SYMMETRY_PREVIEW_DRAW`] the injection replaces, ending this far before its end.
pub const SYMMETRY_PREVIEW_DRAW_LEN: usize = 15;
pub const SYMMETRY_PREVIEW_DRAW_TAIL: isize = 3;

/// Bytes of [`SYMMETRY_COPY_MATRIX`] and [`PLACE_COMPONENT_MATRIX`] that are the matrix copy,
/// at their ends.
pub const PLACEMENT_MATRIX_COPY_LEN: usize = 31;

// ---------------------------------------------------------------------------------------
// transform_edit

/// The body of the editor's mirror-X key handler (at `0x140855e3f`), which runs when the key
/// was just pressed (R15D, R14D on 1.15.27, is 1) and RDI is the editor.
#[rustfmt::skip]
pub const MIRROR_KEY_X: Aob = Aob {
    finds: "the editor's mirror X key handler",
    version: version::V1_15_28,
    build: || generate_aob_pattern![
        0x48, 0x8b, 0x8f, _, _, _, _,                   // MOV    RCX,qword ptr [RDI + 0x15b8]  (placing definition; RDI = editor)
        0x0f, 0xb6, 0x41, _,                            // MOVZX  EAX,byte ptr [RCX + 0x40]     (its mirror bits)
        0x41, 0x32, _,                                  // XOR    AL,R15B   (= 1; R14B on 1.15.27)
        0x0f, 0xb6, 0xc0,                               // MOVZX  EAX,AL
        0x48, 0x8b, 0x0c, 0xc1,                         // MOV    RCX,qword ptr [RCX + RAX*8]
        0x48, 0x89, _, _, _, _, _,                      // MOV    qword ptr [RDI + 0x15b8],_    (the mirrored variant)
        0x48, 0x8d, 0x8f, _, _, _, _,                   // LEA    RCX,[RDI + 0x15c0]            (placement group)
        0x0f, 0xb6, 0x91, _, _, _, _,                   // MOVZX  EDX,byte ptr [RCX + 0x1e8]    (its mirror bits)
        0x41, 0x32, _,                                  // XOR    DL,R15B
        0xe8, _, _, _, _                                // CALL   set_mirror
    ],
};

/// The body of the editor's mirror-Y key handler (in `FUN_1407f43b0`, at `0x1407f5134`), which
/// runs when the key was just pressed (`R14D == 1`) and RDI is the editor.
#[rustfmt::skip]
pub const MIRROR_KEY_Y: Aob = Aob {
    finds: "the editor's mirror Y key handler",
    version: version::V1_15_27,
    build: || generate_aob_pattern![
        0x48, 0x8b, 0x8f, _, _, _, _,                   // MOV    RCX,qword ptr [RDI + 0x15b8]  (placing definition; RDI = editor)
        0x0f, 0xb6, 0x41, _,                            // MOVZX  EAX,byte ptr [RCX + 0x40]     (its mirror bits)
        0x34, 0x02,                                     // XOR    AL,0x2
        0x0f, 0xb6, 0xc0,                               // MOVZX  EAX,AL
        0x48, 0x8b, 0x0c, 0xc1,                         // MOV    RCX,qword ptr [RCX + RAX*8]
        0x48, 0x89, _, _, _, _, _,                      // MOV    qword ptr [RDI + 0x15b8],_    (the mirrored variant)
        0x48, 0x8d, 0x8f, _, _, _, _,                   // LEA    RCX,[RDI + 0x15c0]            (placement group)
        0x0f, 0xb6, 0x91, _, _, _, _,                   // MOVZX  EDX,byte ptr [RCX + 0x1e8]    (its mirror bits)
        0x80, 0xf2, 0x02,                               // XOR    DL,0x2
        0xe8, _, _, _, _                                // CALL   set_mirror
    ],
};

/// The body of the editor's mirror-Z key handler (in `FUN_1407f43b0`, at `0x1407f5178`), which
/// runs when the key was just pressed (`R14D == 1`) and RDI is the editor.
#[rustfmt::skip]
pub const MIRROR_KEY_Z: Aob = Aob {
    finds: "the editor's mirror Z key handler",
    version: version::V1_15_27,
    build: || generate_aob_pattern![
        0x48, 0x8b, 0x8f, _, _, _, _,                   // MOV    RCX,qword ptr [RDI + 0x15b8]  (placing definition; RDI = editor)
        0x0f, 0xb6, 0x41, _,                            // MOVZX  EAX,byte ptr [RCX + 0x40]     (its mirror bits)
        0x48, 0x83, 0xf0, 0x04,                         // XOR    RAX,0x4
        0x48, 0x8b, 0x04, 0xc1,                         // MOV    RAX,qword ptr [RCX + RAX*8]
        0x48, 0x89, _, _, _, _, _,                      // MOV    qword ptr [RDI + 0x15b8],_    (the mirrored variant)
        0x48, 0x8d, 0x8f, _, _, _, _,                   // LEA    RCX,[RDI + 0x15c0]            (placement group)
        0x0f, 0xb6, 0x91, _, _, _, _,                   // MOVZX  EDX,byte ptr [RCX + 0x1e8]    (its mirror bits)
        0x80, 0xf2, 0x04,                               // XOR    DL,0x4
        0xe8, _, _, _, _                                // CALL   set_mirror
    ],
};

#[rustfmt::skip]
pub const SET_PLACEMENT_MIRROR: Aob = Aob {
    finds: "entry of the placement's `set_mirror(group, bits)` (`FUN_1403923e0`, called by the editor's mirror keys)",
    version: version::V1_15_27,
    build: || generate_aob_pattern![
        0x48, 0x89, 0x5c, 0x24, 0x08,                   // MOV    qword ptr [RSP + 0x8],RBX
        0x48, 0x89, 0x6c, 0x24, 0x10,                   // MOV    qword ptr [RSP + 0x10],RBP
        0x48, 0x89, 0x74, 0x24, 0x18,                   // MOV    qword ptr [RSP + 0x18],RSI
        0x57,                                           // PUSH   RDI
        0x41, 0x56,                                     // PUSH   R14
        0x41, 0x57,                                     // PUSH   R15
        0x48, 0x83, 0xec, 0x20,                         // SUB    RSP,0x20
        0x0f, 0xb6, 0x81, _, _, _, _,                   // MOVZX  EAX,byte ptr [RCX + 0x1e8]  (current bits)
        0x0f, 0xb6, 0xea,                               // MOVZX  EBP,DL
        0x0f, 0xb6, 0xf0,                               // MOVZX  ESI,AL
        0x44, 0x0f, 0xb6, 0xf0,                         // MOVZX  R14D,AL
        0x44, 0x0f, 0xb6, 0xfa,                         // MOVZX  R15D,DL
        0x40, 0x80, 0xe6, 0x02,                         // AND    SIL,0x2
        0x41, 0x80, 0xe6, 0x04,                         // AND    R14B,0x4
        0x40, 0x80, 0xe5, 0x02,                         // AND    BPL,0x2
        0x41, 0x80, 0xe7, 0x04,                         // AND    R15B,0x4
        0x32, 0xc2                                      // XOR    AL,DL
    ],
};

#[rustfmt::skip]
pub const UPDATE_QUATERNION: Aob = Aob {
    finds: "entry of the placement transform's `update_quaternion(transform)`",
    version: version::V1_12_2,
    build: || generate_aob_pattern![
        0x40, 0x53,                                                // PUSH       RBX
        0x48, 0x81, 0xec, 0x80, 0x00, 0x00, 0x00,                  // SUB        RSP,0x80
        0x48, 0x8b, 0x05, _, _, _, _,                              // MOV        RAX,qword ptr _
        0x48, 0x33, 0xc4,                                          // XOR        RAX,RSP
        0x48, 0x89, 0x44, 0x24, 0x70,                              // MOV        qword ptr [RSP + local_18],RAX
        0x48, 0x8b, 0xd9,                                          // MOV        RBX,transform
        0xc7, 0x81, 0x1c, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00 // MOV        dword ptr [RCX + transform->field33_0x11c],0x0
    ],
};

/// Written 2024-09-08, before the 1.12.2 update.
#[rustfmt::skip]
pub const QUATERNION_SLERP_COPY: Aob = Aob {
    finds: "the call that sets the placement's display matrix from the interpolated quaternion",
    version: version::UNKNOWN,
    build: || generate_aob_pattern![
        0x48, 0x8d, 0x93, 0xc0, 0x00, 0x00, 0x00, // LEA        RDX,[RBX + 0xc0]
        0x48, 0x8d, 0x4c, 0x24, 0x20,             // LEA        RCX,[RSP + 0x20]
        0xe8, _, _, _, _                          // CALL       quaternion_to_matrix3f
    ],
};

/// Written 2024-09-09, before the 1.12.2 update.
#[rustfmt::skip]
pub const ROTATION_STEP_COUNT: Aob = Aob {
    finds: "the calculation of a loop's increment count in component placement, which is 0 (so the loop hangs) for some matrices",
    version: version::UNKNOWN,
    build: || generate_aob_pattern![
        0x41, 0x03, 0xc6,       // ADD        EAX,R14D
        0x8b, 0x4d, 0x18,       // MOV        ECX,dword ptr [RBP + 0x18]
        0x41, 0x0f, 0xaf, 0xc9, // IMUL       ECX,R9D
        0x03, 0xc1,             // ADD        EAX,ECX
        0x99,                   // CDQ
        0x33, 0xc2,             // XOR        EAX,EDX
        0x2b, 0xc2              // SUB        EAX,EDX
    ],
};

/// The code of [`ROTATION_STEP_COUNT`] with the hang already fixed by another mod: the swml mod
/// Performance Mod (`physics_fixes`, "part placing", seen in 0.33.0) replaces the `CDQ; XOR; SUB`
/// of each of the three increment counts by a call of [`STEP_COUNT_GUARD`]. The other two calls
/// are at `ROTATION_STEP_COUNT_GUARD_CALLS` too.
#[rustfmt::skip]
pub const ROTATION_STEP_COUNT_GUARDED: Aob = Aob {
    finds: "another mod's guard on a loop's increment count in component placement",
    version: version::V1_15_33,
    build: || generate_aob_pattern![
        0x41, 0x03, 0xc6,       // ADD        EAX,R14D
        0x8b, 0x4d, 0x18,       // MOV        ECX,dword ptr [RBP + 0x18]
        0x41, 0x0f, 0xaf, 0xc9, // IMUL       ECX,R9D
        0x03, 0xc1,             // ADD        EAX,ECX
        0xe8, _, _, _, _,       // CALL       guard
        0x89, 0x44, 0x24, _     // MOV        dword ptr [RSP + 0x5c],EAX
    ],
};
/// Where the calls of the guard are, from the start of [`ROTATION_STEP_COUNT_GUARDED`].
pub const ROTATION_STEP_COUNT_GUARD_CALLS: [isize; 3] = [-0x44, -0x19, 0xc];
/// What the calls run: `EAX = max(abs(EAX), 1)`.
#[rustfmt::skip]
pub const STEP_COUNT_GUARD: [u8; 12] = [
    0x99,                   // CDQ
    0x33, 0xc2,             // XOR        EAX,EDX
    0x2b, 0xc2,             // SUB        EAX,EDX
    0x83, 0xf8, 0x01,       // CMP        EAX,1
    0x83, 0xd0, 0x00,       // ADC        EAX,0
    0xc3,                   // RET
];

/// Written 2026-06-05, between the 1.15.8 and 1.15.19 updates.
#[rustfmt::skip]
pub const CTRL_CLICK_EYEDROP: Aob = Aob {
    finds: "the Ctrl+Click eyedrop's `set_placing_component(editor, component->flip_type)` call",
    version: version::V1_15_28,
    build: || generate_aob_pattern![
        0x48, 0x8b, 0x51, 0x58,      // MOV        RDX,qword ptr [RCX + 0x58]  (component is in RCX now)
        0x48, 0x8b, 0x12,            // MOV        RDX,qword ptr [RDX]
        0x48, 0x8b, 0xce,            // MOV        RCX,RSI                      (RSI = editor)
        0xe8, _, _, _, _             // CALL       set_placing_component
    ],
};

// ---------------------------------------------------------------------------------------
// crash_notes

#[rustfmt::skip]
pub const CRASH_NOTE_SET: Aob = Aob {
    finds: "entry of `FUN_1401cc590(key, value)`, which sets a note of the game's crash report",
    version: version::V1_15_27,
    build: || generate_aob_pattern![
        0x40, 0x53, 0x56, 0x57,                         // PUSH RBX,RSI,RDI
        0x48, 0x83, 0xec, _,                            // SUB  RSP,0x20
        0x48, 0x8b, 0xf2,                               // MOV  RSI,RDX (value)
        0x48, 0x8b, 0xf9,                               // MOV  RDI,RCX (key)
        0xe8, _, _, _, _,                               // CALL FUN_1401cc130 (the crash reporter)
        0x48, 0x8b, 0xd8,                               // MOV  RBX,RAX
        0x80, 0x78, _, 0x00,                            // CMP  byte [RAX+0x70],0 (enabled)
        0x0f, 0x84, _, _, _, _,                         // JZ   out
        0x48, 0x83, 0x38, 0x00,                         // CMP  qword [RAX],0 (its shared block)
        0x0f, 0x84, _, _, _, _,                         // JZ   out
        0x48, 0x89, 0x6c, 0x24, _,                      // MOV  [RSP+0x40],RBP
        0x4c, 0x89, 0x74, 0x24, _,                      // MOV  [RSP+0x48],R14
        0x4c, 0x89, 0x7c, 0x24, _,                      // MOV  [RSP+0x50],R15
        0x4c, 0x8d, 0x78, _,                            // LEA  R15,[RAX+0x28] (its lock)
        0x49, 0x8b, 0xcf,                               // MOV  RCX,R15
        0xff, 0x15, _, _, _, _                          // CALL EnterCriticalSection
    ],
};

// ---------------------------------------------------------------------------------------
// invalid_position_fixes
// ---------------------------------------------------------------------------------------

// Recover Stuck Bodies, Stop Character on Respawn, Mission Move Crash Fix, World Wrap Fix

/// `mm_physics_scene::event_set_transform`'s apply (its vtable slot 1), run by the physics step
/// for each queued "move this object": copies the new transform into the Bullet body and, for
/// objects of mass 0 only, updates its bounding box. It never touches the activation state.
/// See stormworks-internals `notes/disabled-simulation.md`.
#[rustfmt::skip]
pub const PHYSICS_SET_TRANSFORM_APPLY: Aob = Aob {
    finds: "`mm_physics_scene::event_set_transform`'s apply (`FUN_1401a8a60`, vtable slot 1)",
    version: version::V1_15_32,
    build: || generate_aob_pattern![
        0x48, 0x89, 0x5c, 0x24, 0x18,                   // MOV    [RSP+0x18],RBX
        0x48, 0x89, 0x74, 0x24, 0x20,                   // MOV    [RSP+0x20],RSI
        0x57,                                           // PUSH   RDI
        0x48, 0x81, 0xec, _, _, _, _,                   // SUB    RSP,0xb0
        0x48, 0x8b, 0x05, _, _, _, _,                   // MOV    RAX,[security_cookie]
        0x48, 0x33, 0xc4,                               // XOR    RAX,RSP
        0x48, 0x89, 0x84, 0x24, _, _, _, _,             // MOV    [RSP+0xa0],RAX
        0x48, 0x8b, 0x59, 0x08,                         // MOV    RBX,[RCX+0x8] (object)
        0x48, 0x8b, 0xf2,                               // MOV    RSI,RDX (scene)
        0x48, 0x8b, 0xf9,                               // MOV    RDI,RCX (event)
        0x48, 0x85, 0xdb,                               // TEST   RBX,RBX
        0x0f, 0x84, _, _, _, _,                         // JZ     out
        0x48, 0x8b, 0x9b, 0xb8, 0x00, 0x00, 0x00,       // MOV    RBX,[RBX+0xb8] (btRigidBody)
        0x48, 0x85, 0xdb,                               // TEST   RBX,RBX
        0x74, _,                                        // JZ     out
        0x48, 0x8d, 0x51, 0x10,                         // LEA    RDX,[RCX+0x10] (new transform)
        0x48, 0x8d, 0x4c, 0x24, 0x20,                   // LEA    RCX,[RSP+0x20]
        0xe8, _, _, _, _,                               // CALL   to btTransform
        0xff, 0x83, 0x48, 0x02, 0x00, 0x00,             // INC    [RBX+0x248] (update revision)
        0x0f, 0x10, 0x00,                               // MOVUPS XMM0,[RAX]
        0x0f, 0x11, 0x43, 0x10                          // MOVUPS [RBX+0x10],XMM0 (world transform)
    ],
};

/// A character's set-position (`FUN_14053fcc0(character, world, &position)`, called by its
/// vtable slot 37 for respawns and teleports, by the client's network handler and by the
/// character's own update): checks the position is finite, stores it at `character+0x68` and
/// queues `event_set_transform` for its three physics bodies. It leaves their velocity as it
/// was. See [`crate::internals::respawn`].
#[rustfmt::skip]
pub const CHARACTER_SET_POSITION: Aob = Aob {
    finds: "a character's set-position (`FUN_14053fcc0`)",
    version: version::V1_15_33,
    build: || generate_aob_pattern![
        0x40, 0x55,                                     // PUSH   RBP
        0x53, 0x56, 0x41, 0x56,                         // PUSH   RBX,RSI,R14
        0x48, 0x8d, 0xac, 0x24, _, _, _, _,             // LEA    RBP,[RSP-0x19d8]
        0xb8, _, _, _, _,                               // MOV    EAX,0x1ad8
        0xe8, _, _, _, _,                               // CALL   __chkstk
        0x48, 0x2b, 0xe0,                               // SUB    RSP,RAX
        0x48, 0x8b, 0x05, _, _, _, _,                   // MOV    RAX,[security_cookie]
        0x48, 0x33, 0xc4,                               // XOR    RAX,RSP
        0x48, 0x89, 0x85, _, _, _, _,                   // MOV    [RBP+0x1970],RAX
        0x48, 0x8b, 0xf1,                               // MOV    RSI,RCX (character)
        0x48, 0x89, 0x54, 0x24, _,                      // MOV    [RSP+0x40],RDX (world)
        0x49, 0x8b, 0xc8,                               // MOV    RCX,R8 (position)
        0x49, 0x8b, 0xd8                                // MOV    RBX,R8
    ],
};

/// `event_set_linear_velocity`'s creator (`FUN_1401aef60(world, object, &f32×3)`): stores the
/// velocity on the object (`+0x98`) and queues the event. Identical to the angular one below
/// but for the fields it stores into, which is what tells them apart here.
#[rustfmt::skip]
pub const PHYSICS_SET_LINEAR_VELOCITY: Aob = Aob {
    finds: "the creator of `event_set_linear_velocity` (`FUN_1401aef60`)",
    version: version::V1_15_33,
    build: || generate_aob_pattern![
        0x48, 0x89, 0x5c, 0x24, 0x10,                   // MOV    [RSP+0x10],RBX
        0x48, 0x89, 0x6c, 0x24, 0x18,                   // MOV    [RSP+0x18],RBP
        0x56, 0x57, 0x41, 0x56,                         // PUSH   RSI,RDI,R14
        0x48, 0x83, 0xec, 0x20,                         // SUB    RSP,0x20
        0x49, 0x8b, 0xf8,                               // MOV    RDI,R8 (velocity)
        0x48, 0x8b, 0xda,                               // MOV    RBX,RDX (object)
        0x41, 0x8b, 0x00,                               // MOV    EAX,[R8]
        0x89, 0x82, 0x98, 0x00, 0x00, 0x00,             // MOV    [RDX+0x98],EAX (linear)
        0x41, 0x8b, 0x40, 0x04,                         // MOV    EAX,[R8+0x4]
        0x89, 0x82, 0x9c, 0x00, 0x00, 0x00,             // MOV    [RDX+0x9c],EAX
        0x41, 0x8b, 0x40, 0x08,                         // MOV    EAX,[R8+0x8]
        0x89, 0x82, 0xa0, 0x00, 0x00, 0x00,             // MOV    [RDX+0xa0],EAX
        0x48, 0x8d, 0x71, 0x30                          // LEA    RSI,[RCX+0x30] (event queue)
    ],
};

/// `event_set_angular_velocity`'s creator (`FUN_1401af030(world, object, &f32×3)`): as the
/// linear one, storing into `+0xa4`.
#[rustfmt::skip]
pub const PHYSICS_SET_ANGULAR_VELOCITY: Aob = Aob {
    finds: "the creator of `event_set_angular_velocity` (`FUN_1401af030`)",
    version: version::V1_15_33,
    build: || generate_aob_pattern![
        0x48, 0x89, 0x5c, 0x24, 0x10,                   // MOV    [RSP+0x10],RBX
        0x48, 0x89, 0x6c, 0x24, 0x18,                   // MOV    [RSP+0x18],RBP
        0x56, 0x57, 0x41, 0x56,                         // PUSH   RSI,RDI,R14
        0x48, 0x83, 0xec, 0x20,                         // SUB    RSP,0x20
        0x49, 0x8b, 0xf8,                               // MOV    RDI,R8 (velocity)
        0x48, 0x8b, 0xda,                               // MOV    RBX,RDX (object)
        0x41, 0x8b, 0x00,                               // MOV    EAX,[R8]
        0x89, 0x82, 0xa4, 0x00, 0x00, 0x00,             // MOV    [RDX+0xa4],EAX (angular)
        0x41, 0x8b, 0x40, 0x04,                         // MOV    EAX,[R8+0x4]
        0x89, 0x82, 0xa8, 0x00, 0x00, 0x00,             // MOV    [RDX+0xa8],EAX
        0x41, 0x8b, 0x40, 0x08,                         // MOV    EAX,[R8+0x8]
        0x89, 0x82, 0xac, 0x00, 0x00, 0x00,             // MOV    [RDX+0xac],EAX
        0x48, 0x8d, 0x71, 0x30                          // LEA    RSI,[RCX+0x30] (event queue)
    ],
};

/// In the addon/mission code's move of a group of objects (`FUN_1406408f0`, from the addon
/// event pass `FUN_14063b500`): for each record, after shifting its position, it loads the
/// record's physics owner (`MOV RCX,[RDI+0xe0]`) and moves `owner->+8` with `FUN_14052d4e0`,
/// with no null check. A record without an owner, as in the backlog a stalled respawn leaves,
/// crashes it (read of `0x8`). The pattern starts 8 bytes before that load
/// ([`MISSION_MOVE_OWNER_LOAD`] is its offset); the load is 7 bytes.
#[rustfmt::skip]
pub const MISSION_MOVE_OWNER: Aob = Aob {
    finds: "the owner load in the mission code's group move (`FUN_1406408f0`)",
    version: version::V1_15_33,
    build: || generate_aob_pattern![
        0xf2, 0x0f, 0x11, 0x87, _, _, _, _,             // MOVSD  [RDI+0x80],XMM0 (record z)
        0x48, 0x8b, 0x8f, _, _, _, _,                   // MOV    RCX,[RDI+0xe0] (owner) <- patched
        0x4c, 0x8d, 0x45, _,                            // LEA    R8,[RBP-0x48] (offset)
        0x48, 0x8b, 0x5d, _,                            // MOV    RBX,[RBP-0x78]
        0x48, 0x8b, 0x53, _,                            // MOV    RDX,[RBX+0x18] (world)
        0x48, 0x8b, 0x49, 0x08,                         // MOV    RCX,[RCX+0x8] (faults on null)
        0xe8, _, _, _, _,                               // CALL   FUN_14052d4e0
        0x48, 0x8b, 0x8b, _, _, _, _,                   // MOV    RCX,[RBX+0xa8]
        0x48, 0x8b, 0x01,                               // MOV    RAX,[RCX]
        0x44, 0x8b, 0x4f, 0x04                          // MOV    R9D,[RDI+0x4] (record id)
    ],
};
/// Offset of the 7-byte `MOV RCX,[RDI+0xe0]` in [`MISSION_MOVE_OWNER`].
pub const MISSION_MOVE_OWNER_LOAD: usize = 8;

/// The application of the worlds' wrap-around (`FUN_1406408f0(owner, ...)`, nine pointer-sized
/// arguments, from the addon pass `FUN_14063b500`): shifts every tracked record, character and
/// object by each pending wrap request's offset. See [`crate::internals::world_wrap`].
#[rustfmt::skip]
pub const WORLD_WRAP_APPLY: Aob = Aob {
    finds: "the application of the worlds' wrap-around (`FUN_1406408f0`)",
    version: version::V1_15_33,
    build: || generate_aob_pattern![
        0x48, 0x8b, 0xc4,                               // MOV    RAX,RSP
        0x55, 0x53, 0x56, 0x57,                         // PUSH   RBP,RBX,RSI,RDI
        0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57, // PUSH   R12,R13,R14,R15
        0x48, 0x8d, 0xa8, _, _, _, _,                   // LEA    RBP,[RAX-0x588]
        0x48, 0x81, 0xec, _, _, _, _,                   // SUB    RSP,0x678
        0x0f, 0x29, 0x70, _,                            // MOVAPS [RAX-0x58],XMM6
        0x0f, 0x29, 0x78, _,                            // MOVAPS [RAX-0x68],XMM7
        0x44, 0x0f, 0x29, 0x40, _,                      // MOVAPS [RAX-0x78],XMM8
        0x44, 0x0f, 0x29, 0x88, _, _, _, _,             // MOVAPS [RAX-0x88],XMM9
        0x44, 0x0f, 0x29, 0x90, _, _, _, _,             // MOVAPS [RAX-0x98],XMM10
        0x44, 0x0f, 0x29, 0x98, _, _, _, _,             // MOVAPS [RAX-0xa8],XMM11
        0x44, 0x0f, 0x29, 0xa0, _, _, _, _,             // MOVAPS [RAX-0xb8],XMM12
        0x44, 0x0f, 0x29, 0xa8, _, _, _, _,             // MOVAPS [RAX-0xc8],XMM13
        0x44, 0x0f, 0x29, 0xb0, _, _, _, _,             // MOVAPS [RAX-0xd8],XMM14
        0x44, 0x0f, 0x29, 0xb8, _, _, _, _,             // MOVAPS [RAX-0xe8],XMM15
        0x48, 0x8b, 0x05, _, _, _, _,                   // MOV    RAX,[security_cookie]
        0x48, 0x33, 0xc4,                               // XOR    RAX,RSP
        0x48, 0x89, 0x85, _, _, _, _,                   // MOV    [RBP+0x490],RAX
        0x49, 0x8b, 0xd9,                               // MOV    RBX,R9
        0x48, 0x89, 0x5d, _,                            // MOV    [RBP-0x70],RBX
        0x4c, 0x89, 0x45, _,                            // MOV    [RBP-0x20],R8
        0x48, 0x89, 0x95, _, _, _, _,                   // MOV    [RBP+0x80],RDX
        0x48, 0x8b, 0xf1,                               // MOV    RSI,RCX (owner)
        0x48, 0x89, 0x4d, _                             // MOV    [RBP-0x18],RCX
    ],
};

// Far Position Crash Fix

/// The map lookup at a world point (`FUN_140326bb0(x, z, tiles) -> f32`, a height): it reads
/// the 2×2 half-tiles around the point into a 4-entry array on the stack and interpolates
/// between them. For a point more than about 2.1e9 m out (or ±inf), its tile index overflows
/// and it indexes past the array (the fish spawner's crash, read of 0x5 at `+0x326dcf`). See
/// stormworks-internals `notes/fish-spawn-crash.md`.
#[rustfmt::skip]
pub const MAP_SAMPLE: Aob = Aob {
    finds: "the map lookup at a world point (`FUN_140326bb0`)",
    version: version::V1_15_33,
    build: || generate_aob_pattern![
        0x48, 0x8b, 0xc4,                               // MOV    RAX,RSP
        0x48, 0x89, 0x58, 0x20,                         // MOV    [RAX+0x20],RBX
        0x55, 0x56, 0x57,                               // PUSH   RBP,RSI,RDI
        0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57, // PUSH   R12,R13,R14,R15
        0x48, 0x81, 0xec, _, _, _, _,                   // SUB    RSP,0x620
        0x0f, 0x29, 0x70, _,                            // MOVAPS [RAX-0x48],XMM6
        0x0f, 0x29, 0x78, _,                            // MOVAPS [RAX-0x58],XMM7
        0x44, 0x0f, 0x29, 0x40, _,                      // MOVAPS [RAX-0x68],XMM8
        0x44, 0x0f, 0x29, 0x48, _,                      // MOVAPS [RAX-0x78],XMM9
        0x48, 0x8b, 0x05, _, _, _, _,                   // MOV    RAX,[security_cookie]
        0x48, 0x33, 0xc4,                               // XOR    RAX,RSP
        0x48, 0x89, 0x84, 0x24, _, _, _, _,             // MOV    [RSP+0x5d0],RAX
        0x49, 0x8b, 0xe8,                               // MOV    RBP,R8 (tiles)
        0x0f, 0x28, 0xf9,                               // MOVAPS XMM7,XMM1 (z)
        0x44, 0x0f, 0x28, 0xc0,                         // MOVAPS XMM8,XMM0 (x)
        0x4c, 0x8d, 0x2d, _, _, _, _,                   // LEA    R13,[half-tile destructor]
        0x4c, 0x89, 0x6c, 0x24, 0x20,                   // MOV    [RSP+0x20],R13
        0x4c, 0x8d, 0x0d, _, _, _, _,                   // LEA    R9,[half-tile constructor]
        0xba, 0x68, 0x01, 0x00, 0x00,                   // MOV    EDX,0x168 (half-tile size)
        0x41, 0xb8, 0x04, 0x00, 0x00, 0x00,             // MOV    R8D,0x4 (2×2 of them)
        0x48, 0x8d, 0x4c, 0x24, _,                      // LEA    RCX,[RSP+0x30]
        0xe8, _, _, _, _                                // CALL   eh_vector_constructor_iterator
    ],
};

/// The map screen's grid (`FUN_140711630(map, _, _, camera, scale)`, called from `map_render`
/// `0x14070cd60`): lines every `spacing` metres across the view, the position kept in an `f32`.
/// With the camera far out (a flung player, "centre on player") the spacing is below the `f32`
/// step there and the loop never ends: the game hangs. See [`crate::internals::map::grid_lines`].
#[rustfmt::skip]
pub const MAP_GRID: Aob = Aob {
    finds: "the map screen's grid drawing (`FUN_140711630`)",
    version: version::V1_15_33,
    build: || generate_aob_pattern![
        0x48, 0x8b, 0xc4,                               // MOV    RAX,RSP
        0x48, 0x89, 0x58, 0x10,                         // MOV    [RAX+0x10],RBX
        0x48, 0x89, 0x70, 0x18,                         // MOV    [RAX+0x18],RSI
        0x48, 0x89, 0x78, 0x20,                         // MOV    [RAX+0x20],RDI
        0x55, 0x41, 0x56, 0x41, 0x57,                   // PUSH   RBP,R14,R15
        0x48, 0x8d, 0xa8, _, _, _, _,                   // LEA    RBP,[RAX-0x128]
        0x48, 0x81, 0xec, _, _, _, _,                   // SUB    RSP,0x210
        0x0f, 0x29, 0x70, _,                            // MOVAPS [RAX-0x28],XMM6
        0x0f, 0x29, 0x78, _,                            // MOVAPS [RAX-0x38],XMM7
        0x44, 0x0f, 0x29, 0x40, _,                      // MOVAPS [RAX-0x48],XMM8
        0x44, 0x0f, 0x29, 0x48, _,                      // MOVAPS [RAX-0x58],XMM9
        0x44, 0x0f, 0x29, 0x50, _,                      // MOVAPS [RAX-0x68],XMM10
        0x44, 0x0f, 0x29, 0x58, _,                      // MOVAPS [RAX-0x78],XMM11
        0x44, 0x0f, 0x29, 0xa0, _, _, _, _,             // MOVAPS [RAX-0x88],XMM12
        0x44, 0x0f, 0x29, 0xa8, _, _, _, _,             // MOVAPS [RAX-0x98],XMM13
        0x44, 0x0f, 0x29, 0xb0, _, _, _, _,             // MOVAPS [RAX-0xa8],XMM14
        0x44, 0x0f, 0x29, 0xb8, _, _, _, _,             // MOVAPS [RAX-0xb8],XMM15
        0x48, 0x8b, 0x05, _, _, _, _,                   // MOV    RAX,[security_cookie]
        0x48, 0x33, 0xc4,                               // XOR    RAX,RSP
        0x48, 0x89, 0x45, _,                            // MOV    [RBP+0x60],RAX
        0xf3, 0x41, 0x0f, 0x10, 0x81, _, _, _, _,       // MOVSS  XMM0,[R9+0x284] (camera top)
        0x4d, 0x8b, 0xf1,                               // MOV    R14,R9 (camera)
        0xf3, 0x41, 0x0f, 0x5c, 0x81, _, _, _, _,       // SUBSS  XMM0,[R9+0x280] (camera bottom)
        0xf3, 0x0f, 0x10, 0x3d, _, _, _, _,             // MOVSS  XMM7,[8000.0] (first spacing)
        0x44, 0x0f, 0x28, 0xc2,                         // MOVAPS XMM8,XMM2
        0xf3, 0x44, 0x0f, 0x10, 0x0d, _, _, _, _,       // MOVSS  XMM9,[0.5]
        0x44, 0x0f, 0x28, 0xd9,                         // MOVAPS XMM11,XMM1
        0x4c, 0x8b, 0xf9,                               // MOV    R15,RCX (map)
        0xf3, 0x0f, 0x59, 0x05, _, _, _, _,             // MULSS  XMM0,[0.125]
        0x0f, 0x2f, 0xf8,                               // COMISS XMM7,XMM0
        0x72                                            // JC     (spacing loop)
    ],
};

/// The wrap of the drifting field around the player (`FUN_14032f1b0(field, &centre)`, from
/// `FUN_14032e9d0` on `scene+0x5d8` in the world step): moves each record back into its box one
/// box size at a time, which never ends with the player far out. See
/// [`crate::internals::ambient_field::snap`].
#[rustfmt::skip]
pub const AMBIENT_FIELD_WRAP: Aob = Aob {
    finds: "the wrap of the drifting field around the player (`FUN_14032f1b0`)",
    version: version::V1_15_33,
    build: || generate_aob_pattern![
        0xf3, 0x0f, 0x10, 0x81, _, _, _, _,             // MOVSS  XMM0,[RCX+0x13c] (box size)
        0x45, 0x33, 0xd2,                               // XOR    R10D,R10D
        0x45, 0x8b, 0xca,                               // MOV    R9D,R10D
        0xf3, 0x0f, 0x59, 0x05, _, _, _, _,             // MULSS  XMM0,[0.5]
        0x0f, 0x5a, 0xd0,                               // CVTPS2PD XMM2,XMM0 (half)
        0x44, 0x39, 0x51, _,                            // CMP    [RCX+0x48],R10D (count)
        0x0f, 0x86, _, _, _, _,                         // JBE    (next list)
        0x0f, 0x1f, 0x40, 0x00,                         // NOP
        0x66, 0x0f, 0x1f, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00, // NOP
        0xf2, 0x0f, 0x10, 0x1a,                         // MOVSD  XMM3,[RDX] (centre x)
        0x41, 0x8b, 0xc1,                               // MOV    EAX,R9D
        0x0f, 0x28, 0xc3,                               // MOVAPS XMM0,XMM3
        0xf2, 0x0f, 0x58, 0xc2,                         // ADDSD  XMM0,XMM2
        0x4c, 0x8d, 0x04, 0x80,                         // LEA    R8,[RAX+RAX*4] (stride 0x28)
        0x48, 0x8b, 0x41, _,                            // MOV    RAX,[RCX+0x38] (records)
        0xf2, 0x42, 0x0f, 0x10, 0x0c, 0xc0,             // MOVSD  XMM1,[RAX+R8*8]
        0x66, 0x0f, 0x2f, 0xc8,                         // COMISD XMM1,XMM0
        0x76, _,                                        // JBE
        0xf3, 0x0f, 0x10, 0x81, _, _, _, _,             // MOVSS  XMM0,[RCX+0x13c]
        0xf2, 0x42, 0x0f, 0x10, 0x0c, 0xc0,             // MOVSD  XMM1,[RAX+R8*8]
        0x0f, 0x5a, 0xc0,                               // CVTPS2PD XMM0,XMM0
        0xf2, 0x0f, 0x5c, 0xc8                          // SUBSD  XMM1,XMM0 (one box size back)
    ],
};

/// The bounding sphere of a camera's 8 view corners (`FUN_14018fe50(points, _, &out)`, from
/// `FUN_1406d0070`, on the main thread while rendering): Ritter's algorithm, restarting after
/// every growth. With the camera ~10¹⁷ m out the corners are a few doubles apart, a growth no
/// longer moves the centre, and it restarts forever. See
/// [`crate::internals::bounding_sphere::game_fit_ends`].
#[rustfmt::skip]
pub const VIEW_BOUNDING_SPHERE: Aob = Aob {
    finds: "the bounding sphere fitted around a camera's view (`FUN_14018fe50`)",
    version: version::V1_15_33,
    build: || generate_aob_pattern![
        0x48, 0x8b, 0xc4,                               // MOV    RAX,RSP
        0x48, 0x89, 0x58, 0x08,                         // MOV    [RAX+0x8],RBX
        0x48, 0x89, 0x68, 0x10,                         // MOV    [RAX+0x10],RBP
        0x48, 0x89, 0x70, 0x18,                         // MOV    [RAX+0x18],RSI
        0x48, 0x89, 0x78, 0x20,                         // MOV    [RAX+0x20],RDI
        0x41, 0x56,                                     // PUSH   R14
        0x48, 0x81, 0xec, _, _, _, _,                   // SUB    RSP,0xc0
        0xf2, 0x0f, 0x10, 0x49, 0x20,                   // MOVSD  XMM1,[RCX+0x20] (point 1 y)
        0x4c, 0x8d, 0x49, 0x18,                         // LEA    R9,[RCX+0x18] (point 1)
        0xf2, 0x41, 0x0f, 0x10, 0x11,                   // MOVSD  XMM2,[R9]
        0x49, 0x8b, 0xd8,                               // MOV    RBX,R8 (out)
        0xf2, 0x0f, 0x10, 0x69, 0x08,                   // MOVSD  XMM5,[RCX+0x8] (point 0 y)
        0x4c, 0x8d, 0x41, 0x30,                         // LEA    R8,[RCX+0x30] (point 2)
        0xf2, 0x41, 0x0f, 0x10, 0x41, 0x10,             // MOVSD  XMM0,[R9+0x10]
        0xf2, 0x0f, 0x5c, 0xcd,                         // SUBSD  XMM1,XMM5
        0x0f, 0x29, 0x70, _,                            // MOVAPS [RAX-0x18],XMM6
        0x48, 0x8b, 0xf1,                               // MOV    RSI,RCX (points)
        0x0f, 0x29, 0x78, _,                            // MOVAPS [RAX-0x28],XMM7
        0x44, 0x0f, 0x29, 0x40, _,                      // MOVAPS [RAX-0x38],XMM8
        0xf2, 0x44, 0x0f, 0x10, 0x01,                   // MOVSD  XMM8,[RCX] (point 0 x)
        0xf2, 0x0f, 0x59, 0xc9,                         // MULSD  XMM1,XMM1
        0xf2, 0x41, 0x0f, 0x5c, 0xd0                    // SUBSD  XMM2,XMM8
    ],
};


// ---------------------------------------------------------------------------------------
// vanilla_bugfixes
// ---------------------------------------------------------------------------------------

// Map resize

/// `render_frame_main(simulation, window, _, _, _, _)` (1.15.27 `0x1407b01a0`): draws a frame of
/// the game, 3D scene or map, then the UI. The last two arguments are on the stack. See
/// stormworks-internals `notes/map-rendering.md`.
#[rustfmt::skip]
pub const RENDER_FRAME: Aob = Aob {
    finds: "entry of the game's frame drawing (`FUN_140813340`)",
    version: version::V1_15_33,
    build: || generate_aob_pattern![
        0x48, 0x8b, 0xc4,                               // MOV    RAX,RSP
        0x55, 0x53, 0x56, 0x57,                         // PUSH   RBP,RBX,RSI,RDI
        0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57, // PUSH   R12,R13,R14,R15
        0x48, 0x8d, 0xa8, _, _, _, _,                   // LEA    RBP,[RAX-0x318]
        0x48, 0x81, 0xec, _, _, _, _,                   // SUB    RSP,0x3d8
        0x0f, 0x29, 0x70, _,                            // MOVAPS [RAX-0x58],XMM6
        0x0f, 0x29, 0x78, _,                            // MOVAPS [RAX-0x68],XMM7
        0x44, 0x0f, 0x29, 0x40, _,                      // MOVAPS [RAX-0x78],XMM8
        0x44, 0x0f, 0x29, 0x88, _, _, _, _,             // MOVAPS [RAX-0x88],XMM9
        0x44, 0x0f, 0x29, 0x90, _, _, _, _,             // MOVAPS [RAX-0x98],XMM10
        0x44, 0x0f, 0x29, 0x98, _, _, _, _,             // MOVAPS [RAX-0xa8],XMM11
        0x44, 0x0f, 0x29, 0xa0, _, _, _, _,             // MOVAPS [RAX-0xb8],XMM12
        0x44, 0x0f, 0x29, 0xa8, _, _, _, _,             // MOVAPS [RAX-0xc8],XMM13
        0x44, 0x0f, 0x29, 0xb0, _, _, _, _,             // MOVAPS [RAX-0xd8],XMM14
        0x44, 0x0f, 0x29, 0xb8, _, _, _, _,             // MOVAPS [RAX-0xe8],XMM15
        0x48, 0x8b, 0x05, _, _, _, _,                   // MOV    RAX,[security_cookie]
        0x48, 0x33, 0xc4,                               // XOR    RAX,RSP
        0x48, 0x89, 0x85, _, _, _, _,                   // MOV    [RBP+0x220],RAX
        0x4d, 0x8b, 0xf9,                               // MOV    R15,R9
        0x4c, 0x89, 0x4c, 0x24, _,                      // MOV    [RSP+0x58],R9
        0x4d, 0x8b, 0xe8,                               // MOV    R13,R8
        0x48, 0x8b, 0xf2,                               // MOV    RSI,RDX (window)
        0x48, 0x89, 0x54, 0x24, _,                      // MOV    [RSP+0x48],RDX
        0x4c, 0x8b, 0xf1,                               // MOV    R14,RCX (simulation)
        0x48, 0x8b, 0x85, _, _, _, _,                   // MOV    RAX,[RBP+0x340] (5th argument)
        0x48, 0x89, 0x44, 0x24, _,                      // MOV    [RSP+0x50],RAX
        0x48, 0x8b, 0xbd, _, _, _, _                    // MOV    RDI,[RBP+0x348] (6th argument)
    ],
};

// Fast Server Join

/// The loop that waits for Steam to confirm the client's auth ticket when joining a server, in
/// `FUN_14029d620` (1.15.32; `FUN_14029cbe0` on 1.15.28), which turns the ticket into hex text
/// for the handshake: `while (now < start + 5000 && !confirmed) Sleep(10);`. The confirmation
/// comes from a Steam callback, which only the main thread delivers, and this is the main thread:
/// so it always waits the full 5 s. See stormworks-internals `notes/join-flow.md`.
/// `JOIN_WAIT_SLEEP_CALL` is the `CALL [Sleep]` inside it (`FF 15 rel32`).
#[rustfmt::skip]
pub const JOIN_WAIT_LOOP: Aob = Aob {
    finds: "the wait for Steam's auth ticket callback when joining a server (`FUN_14029d620`)",
    version: version::V1_15_32,
    build: || generate_aob_pattern![
        0x80, 0x7c, 0x24, _, 0x00,                      // CMP  byte [RSP+0x48],0 (confirmed)
        0x75, _,                                        // JNZ  done
        0xb9, 0x0a, 0x00, 0x00, 0x00,                   // MOV  ECX,10
        0xff, 0x15, _, _, _, _,                         // CALL [Sleep]
        0xe8, _, _, _, _,                               // CALL now (ms)
        0x3b, 0xd8,                                     // CMP  EBX,EAX (start + 5000)
        0x77, _                                         // JA   loop
    ],
};
pub const JOIN_WAIT_SLEEP_CALL: usize = 12;

// Cabin Air Fix

/// Which room a world point is in, for one body (`FUN_1404f34d0`): `(system, &point, &out,
/// &index) -> found`. Places the point with the body step's copy of the body's pose
/// (`system+0x588`).
#[rustfmt::skip]
pub const ROOM_AT_POINT: Aob = Aob {
    finds: "the lookup of the room a point is in (`FUN_1404f34d0`)",
    version: version::V1_15_33,
    build: || generate_aob_pattern![
        0x48, 0x8b, 0xc4,                               // MOV    RAX,RSP
        0x48, 0x89, 0x58, 0x08,                         // MOV    [RAX+0x8],RBX
        0x48, 0x89, 0x68, 0x10,                         // MOV    [RAX+0x10],RBP
        0x48, 0x89, 0x70, 0x18,                         // MOV    [RAX+0x18],RSI
        0x48, 0x89, 0x78, 0x20,                         // MOV    [RAX+0x20],RDI
        0x41, 0x56,                                     // PUSH   R14
        0x48, 0x81, 0xec, _, _, _, _,                   // SUB    RSP,0xb0
        0xf2, 0x0f, 0x10, 0x91, _, _, _, _,             // MOVSD  XMM2,[RCX+0x150] (sphere centre)
        0x4d, 0x8b, 0xf1,                               // MOV    R14,R9
        0xf2, 0x0f, 0x10, 0x99, _, _, _, _,             // MOVSD  XMM3,[RCX+0x158]
        0x0f, 0x28, 0xc2,                               // MOVAPS XMM0,XMM2
        0xf2, 0x0f, 0x59, 0x81, _, _, _, _              // MULSD  XMM0,[RCX+0x528] (forward copy)
    ],
};


/// In an object's update (`FUN_14053af40`), the call that finds the room a character breathes
/// from: it clears `character + 0x618..0x628` (flag `+0x61c`, vehicle, body, room index), then
/// asks each body with [`ROOM_AT_POINT`] for a point on the character (`FUN_1405457d0`). A miss
/// leaves no room for the tick: the character breathes the outside air. The call is at `+0x13`.
#[rustfmt::skip]
pub const CHARACTER_ROOM_CALL: Aob = Aob {
    finds: "the lookup of the room a character breathes from (in `FUN_14053af40`)",
    version: version::V1_15_33,
    build: || generate_aob_pattern![
        0x4c, 0x8d, 0x4c, 0x24, _,                      // LEA    R9,[RSP+0x70] (&index)
        0x4c, 0x8d, 0x87, _, _, _, _,                   // LEA    R8,[RDI+0x618]
        0x48, 0x8d, 0x55, _,                            // LEA    RDX,[RBP-0x80] (&point)
        0x49, 0x8b, 0xcf,                               // MOV    RCX,R15 (system)
        0xe8, _, _, _, _,                               // CALL   FUN_1404f34d0
        0x84, 0xc0,                                     // TEST   AL,AL
        0x75, 0x04,                                     // JNZ    found
        0xff, 0xc3,                                     // INC    EBX (next body)
        0xeb, _,                                        // JMP    loop
        0xc6, 0x87, _, _, _, _, 0x01                    // MOV    byte [RDI+0x61c],1
    ],
};

// Server List Fix

/// Refreshing the Internet server list (`c_stormworks_server_manager`, `FUN_14074ce90`):
/// `(manager)`. Releases the last query, clears the list (the `call` at `+0x36`), asks Steam for
/// a new one.
#[rustfmt::skip]
pub const SERVER_LIST_REFRESH: Aob = Aob {
    finds: "the refresh of the Internet server list (`FUN_14074ce90`)",
    version: version::V1_15_33,
    build: || generate_aob_pattern![
        0x40, 0x53,                                     // PUSH   RBX
        0x48, 0x83, 0xec, _,                            // SUB    RSP,0x30
        0x48, 0x83, 0x79, _, 0x00,                      // CMP    qword ptr [RCX+0x8],0x0 (request)
        0x48, 0x8b, 0xd9,                               // MOV    RBX,RCX
        0x74, _,                                        // JZ     no request
        0x48, 0x8d, 0x0d, _, _, _, _,                   // LEA    RCX,[steam accessor]
        0xff, 0x15, _, _, _, _,                         // CALL   [SteamInternal_ContextInit]
        0x48, 0x8b, 0x53, _,                            // MOV    RDX,[RBX+0x8]
        0x48, 0x8b, 0x08,                               // MOV    RCX,[RAX]
        0x48, 0x8b, 0x01,                               // MOV    RAX,[RCX]
        0xff, 0x50, _,                                  // CALL   [RAX+0x30] (ReleaseRequest)
        0x48, 0xc7, 0x43, _, 0x00, 0x00, 0x00, 0x00,    // MOV    qword ptr [RBX+0x8],0
        0x48, 0x8d, 0x4b, _,                            // LEA    RCX,[RBX+0x18] (the list)
        0xe8, _, _, _, _,                               // CALL   clear (FUN_140912b40)
        0x48, 0x8d, 0x0d, _, _, _, _,                   // LEA    RCX,[steam accessor]
        0xff, 0x15, _, _, _, _,                         // CALL   [SteamInternal_ContextInit]
        0x4c, 0x8d, 0x43, _,                            // LEA    R8,[RBX+0x10] (filters)
        0x48, 0x89, 0x5c, 0x24, _,                      // MOV    [RSP+0x20],RBX (response)
        0xba, _, _, _, _,                               // MOV    EDX,573090
        0x41, 0xb9, 0x01, 0x00, 0x00, 0x00              // MOV    R9D,1
    ],
};

/// The server list's `ServerResponded(manager, request, index)` (`FUN_14074c880`, its vtable slot
/// 0): appends the server.
#[rustfmt::skip]
pub const SERVER_LIST_RESPONDED: Aob = Aob {
    finds: "the server list's ServerResponded (`FUN_14074c880`)",
    version: version::V1_15_33,
    build: || generate_aob_pattern![
        0x48, 0x89, 0x5c, 0x24, 0x20,                   // MOV    [RSP+0x20],RBX
        0x55, 0x56, 0x57,                               // PUSH   RBP,RSI,RDI
        0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57, // PUSH   R12,R13,R14,R15
        0x48, 0x8d, 0x6c, 0x24, _,                      // LEA    RBP,[RSP-0x27]
        0x48, 0x81, 0xec, _, _, _, _,                   // SUB    RSP,0xf0
        0x48, 0x8b, 0x05, _, _, _, _,                   // MOV    RAX,[security cookie]
        0x48, 0x33, 0xc4,                               // XOR    RAX,RSP
        0x48, 0x89, 0x45, _,                            // MOV    [RBP+0x17],RAX
        0x41, 0x8b, 0xf8,                               // MOV    EDI,R8D (index)
        0x48, 0x8b, 0xda,                               // MOV    RBX,RDX (request)
        0x48, 0x8b, 0xf1,                               // MOV    RSI,RCX (manager)
        0x33, 0xc0,                                     // XOR    EAX,EAX
        0x44, 0x8b, 0xf0,                               // MOV    R14D,EAX
        0x89, 0x44, 0x24, _,                            // MOV    [RSP+0x30],EAX
        0x48, 0x8d, 0x0d, _, _, _, _,                   // LEA    RCX,[steam accessor]
        0xff, 0x15, _, _, _, _,                         // CALL   [SteamInternal_ContextInit]
        0x48, 0x8b, 0x08,                               // MOV    RCX,[RAX]
        0x48, 0x8b, 0x01,                               // MOV    RAX,[RCX]
        0x44, 0x8b, 0xc7,                               // MOV    R8D,EDI
        0x48, 0x8b, 0xd3                                // MOV    RDX,RBX
    ],
};

/// The server list's `ServerFailedToRespond(manager, request, index)` (`FUN_14074cd70`, its vtable
/// slot 1): appends the server marked unresponsive.
#[rustfmt::skip]
pub const SERVER_LIST_FAILED: Aob = Aob {
    finds: "the server list's ServerFailedToRespond (`FUN_14074cd70`)",
    version: version::V1_15_33,
    build: || generate_aob_pattern![
        0x48, 0x89, 0x5c, 0x24, 0x08,                   // MOV    [RSP+0x8],RBX
        0x48, 0x89, 0x6c, 0x24, 0x10,                   // MOV    [RSP+0x10],RBP
        0x48, 0x89, 0x74, 0x24, 0x18,                   // MOV    [RSP+0x18],RSI
        0x57,                                           // PUSH   RDI
        0x48, 0x83, 0xec, 0x20,                         // SUB    RSP,0x20
        0x48, 0x8b, 0xf1,                               // MOV    RSI,RCX (manager)
        0x41, 0x8b, 0xd8,                               // MOV    EBX,R8D (index)
        0x48, 0x8d, 0x0d, _, _, _, _,                   // LEA    RCX,[steam accessor]
        0x48, 0x8b, 0xfa,                               // MOV    RDI,RDX (request)
        0xff, 0x15, _, _, _, _,                         // CALL   [SteamInternal_ContextInit]
        0x44, 0x8b, 0xc3                                // MOV    R8D,EBX
    ],
};

// Grid Edge Fix

/// The voxel tree lookup (`FUN_140944be0(tree, &pos, &node, &origin, size) -> slot`): descends
/// the octree one level per call (it calls itself) without checking that `pos` is inside the
/// cube. See `voxel_tree`.
#[rustfmt::skip]
pub const VOXEL_TREE_LOOKUP: Aob = Aob {
    finds: "entry of the voxel tree lookup (`FUN_140944be0`)",
    version: version::V1_15_33,
    build: || generate_aob_pattern![
        0x48, 0x89, 0x4c, 0x24, 0x08,                   // MOV    [RSP+0x8],RCX
        0x41, 0x54, 0x41, 0x55,                         // PUSH   R12,R13
        0x48, 0x83, 0xec, _,                            // SUB    RSP,0x68
        0x4d, 0x8b, 0x20,                               // MOV    R12,[R8] (node)
        0x4c, 0x8b, 0xea,                               // MOV    R13,RDX (pos)
        0x4d, 0x85, 0xe4,                               // TEST   R12,R12
        0x0f, 0x84, _, _, _, _,                         // JZ     (return 0)
        0x8b, 0x84, 0x24, _, _, _, _,                   // MOV    EAX,[RSP+0xa0] (size)
        0x83, 0xf8, 0x01,                               // CMP    EAX,1
        0x75, _,                                        // JNZ    (descend)
        0x49, 0x8b, 0x04, 0x24                          // MOV    RAX,[R12]
    ],
};

// Missing Collision Crash Fix

/// Adding a `c_scene_object_physics_mesh_static` to the physics scene (`FUN_14030be50(obj,
/// scene)`): hands its prebuilt triangle meshes (`obj+0x208`) to the scene. It does not check
/// that the object's `.phys` loaded; when it didn't, the list is null and the game crashes
/// (read of 0x20 at `+0x1ad592`). See stormworks-internals `notes/tile-phys-null-crash.md`.
#[rustfmt::skip]
pub const SCENE_ADD_PHYSICS_MESH_STATIC: Aob = Aob {
    finds: "the physics scene add of a static mesh scene object (`FUN_14030be50`)",
    version: version::V1_15_33,
    build: || generate_aob_pattern![
        0x48, 0x89, 0x5c, 0x24, 0x10,                   // MOV  [RSP+0x10],RBX
        0x48, 0x89, 0x74, 0x24, 0x18,                   // MOV  [RSP+0x18],RSI
        0x57,                                           // PUSH RDI
        0x48, 0x83, 0xec, _,                            // SUB  RSP,0x40
        0x48, 0x8b, 0xf2,                               // MOV  RSI,RDX (scene)
        0x48, 0x8b, 0xf9,                               // MOV  RDI,RCX (object)
        0x48, 0x8b, 0x91, _, _, _, _,                   // MOV  RDX,[RCX+0x208] (meshes)
        0x48, 0x8b, 0xce,                               // MOV  RCX,RSI
        0xe8, _, _, _, _,                               // CALL mm_physics_scene add prebuilt meshes
        0x33, 0xdb,                                     // XOR  EBX,EBX
        0x48, 0x89, 0x87, _, _, _, _,                   // MOV  [RDI+0x208],RAX
        0x48, 0x89, 0xb7                                // MOV  [RDI+0x200],RSI
    ],
};

/// Adding a `c_scene_object_physics_static` to the physics scene (`FUN_14030b480(obj, scene)`):
/// queues a create event for its physics object (`obj+0x208`) and sets it up. Same missing
/// check as [`SCENE_ADD_PHYSICS_MESH_STATIC`].
#[rustfmt::skip]
pub const SCENE_ADD_PHYSICS_STATIC: Aob = Aob {
    finds: "the physics scene add of a static scene object (`FUN_14030b480`)",
    version: version::V1_15_33,
    build: || generate_aob_pattern![
        0x48, 0x89, 0x5c, 0x24, 0x10,                   // MOV  [RSP+0x10],RBX
        0x48, 0x89, 0x6c, 0x24, 0x18,                   // MOV  [RSP+0x18],RBP
        0x56, 0x57, 0x41, 0x56,                         // PUSH RSI,RDI,R14
        0x48, 0x83, 0xec, _,                            // SUB  RSP,0x20
        0x48, 0x8b, 0xea,                               // MOV  RBP,RDX (scene)
        0x48, 0x8b, 0xf9,                               // MOV  RDI,RCX (object)
        0x48, 0x8b, 0x99, _, _, _, _,                   // MOV  RBX,[RCX+0x208] (physics)
        0xb9, 0x10, 0x00, 0x00, 0x00,                   // MOV  ECX,0x10 (event size)
        0xe8, _, _, _, _,                               // CALL operator new
        0x4c, 0x8b, 0xf0,                               // MOV  R14,RAX
        0x48, 0x89, 0x44, 0x24, _,                      // MOV  [RSP+0x40],RAX
        0x48, 0x8d, 0x05, _, _, _, _,                   // LEA  RAX,[mm_physics_scene::event::vftable]
        0x49, 0x89, 0x06,                               // MOV  [R14],RAX
        0x48, 0x8d, 0x05, _, _, _, _,                   // LEA  RAX,[event_create_* vftable]
        0x49, 0x89, 0x06,                               // MOV  [R14],RAX
        0x49, 0x89, 0x5e, 0x08                          // MOV  [R14+0x8],RBX
    ],
};

// workbench_thread

/// `c_application_state_game`'s step selector `(game, _, application, network)`
/// (`FUN_1408b0b60`): runs the client or the server step. Called by the main thread's frame
/// update, or by the update thread's job (`FUN_1408ad4e0`, holding the thread's ticket lock)
/// while the player is in the world. stormworks-internals `notes/client-tick-queue.md`.
#[rustfmt::skip]
pub const STEP_SELECTOR: Aob = Aob {
    finds: "`c_application_state_game`'s step selector (`FUN_1408b0b60`)",
    version: version::V1_15_33,
    build: || generate_aob_pattern![
        0x48, 0x89, 0x5c, 0x24, 0x20,                   // MOV    [RSP+0x20],RBX
        0x4c, 0x89, 0x44, 0x24, 0x18,                   // MOV    [RSP+0x18],R8
        0x48, 0x89, 0x54, 0x24, 0x10,                   // MOV    [RSP+0x10],RDX
        0x55, 0x56, 0x57,                               // PUSH   RBP,RSI,RDI
        0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57, // PUSH   R12,R13,R14,R15
        0x48, 0x8b, 0xec,                               // MOV    RBP,RSP
        0x48, 0x83, 0xec, _,                            // SUB    RSP,0x70
        0x0f, 0x29, 0x74, 0x24, _,                      // MOVAPS [RSP+0x60],XMM6
        0x4d, 0x8b, 0xe9,                               // MOV    R13,R9 (network)
        0x4d, 0x8b, 0xe0,                               // MOV    R12,R8 (application)
        0x48, 0x8b, 0xf2,                               // MOV    RSI,RDX
        0x4c, 0x8b, 0xf1,                               // MOV    R14,RCX (game)
        0x48, 0x8d, 0xba, _, _, _, _,                   // LEA    RDI,[RDX+0x1a0] (profiler)
        0x48, 0x89, 0x7d, _,                            // MOV    [RBP-0x40],RDI
        0x33, 0xd2,                                     // XOR    EDX,EDX
        0x48, 0x8b, 0xcf,                               // MOV    RCX,RDI
        0xe8, _, _, _, _,                               // CALL   FUN_14020d590
        0x41, 0xff, 0x86, _, _, _, _                    // INC    dword ptr [R14+0xcdd38]
    ],
};

/// In the step selector: the test of the "is server" byte (`DAT_140dc35af`: singleplayer or
/// hosting) that picks the client step. `IS_SERVER_CMP` is the `CMP byte ptr [rip+rel32],0`
/// (`80 3D rel32 00`).
#[rustfmt::skip]
pub const IS_SERVER_CHECK: Aob = Aob {
    finds: "the step selector's test of the \"is server\" byte (in `FUN_1408b0b60`)",
    version: version::V1_15_33,
    build: || generate_aob_pattern![
        0x45, 0x33, 0xc0,                               // XOR    R8D,R8D
        0x33, 0xd2,                                     // XOR    EDX,EDX
        0x48, 0x8b, 0xcf,                               // MOV    RCX,RDI
        0xe8, _, _, _, _,                               // CALL   FUN_14020d870 (profiler)
        0x80, 0x3d, _, _, _, _, 0x00,                   // CMP    byte ptr [is server],0
        0x0f, 0x85, _, _, _, _,                         // JNZ    server step
        0xe8, _, _, _, _,                               // CALL   FUN_14017d0a0
        0x49, 0x8d, 0x86, _, _, _, _,                   // LEA    RAX,[R14+0xce7b8]
        0x48, 0x89, 0x44, 0x24, 0x20,                   // MOV    [RSP+0x20],RAX
        0x4d, 0x8b, 0xcd,                               // MOV    R9,R13
        0x4d, 0x8b, 0xc4,                               // MOV    R8,R12
        0x48, 0x8b, 0xd6                                // MOV    RDX,RSI
    ],
};
pub const IS_SERVER_CMP: usize = 13;

/// `c_application_state_game`'s sub-state switch `(game, _, application)` (`FUN_1408b2180`),
/// run from the frame update when the wanted sub-state differs from the current one. When it
/// leaves the simulation it stops the update thread (`FUN_1408b1e00`, the call at
/// `SUBSTATE_SWITCH_STOP_CALL`); when it enters it, it starts it again.
#[rustfmt::skip]
pub const SUBSTATE_SWITCH: Aob = Aob {
    finds: "`c_application_state_game`'s sub-state switch (`FUN_1408b2180`)",
    version: version::V1_15_33,
    build: || generate_aob_pattern![
        0x48, 0x89, 0x5c, 0x24, 0x08,                   // MOV    [RSP+0x8],RBX
        0x48, 0x89, 0x6c, 0x24, 0x10,                   // MOV    [RSP+0x10],RBP
        0x48, 0x89, 0x74, 0x24, 0x18,                   // MOV    [RSP+0x18],RSI
        0x57,                                           // PUSH   RDI
        0x48, 0x83, 0xec, 0x30,                         // SUB    RSP,0x30
        0x8b, 0x81, _, _, _, _,                         // MOV    EAX,[RCX+0x2f8] (index)
        0x49, 0x8b, 0xf8,                               // MOV    RDI,R8
        0x48, 0x8b, 0xea,                               // MOV    RBP,RDX
        0x48, 0x8b, 0xd9,                               // MOV    RBX,RCX
        0x39, 0x81, _, _, _, _,                         // CMP    [RCX+0x2fc],EAX (wanted)
        0x0f, 0x84, _, _, _, _,                         // JZ     return
        0x48, 0x8b, 0x89, _, _, _, _,                   // MOV    RCX,[RCX+0x2f0] (current)
        0x48, 0x85, 0xc9,                               // TEST   RCX,RCX
        0x74, _,                                        // JZ
        0x48, 0x3b, 0x8b, _, _, _, _,                   // CMP    RCX,[RBX+0xce338] (simulation)
        0x75, _,                                        // JNZ
        0x80, 0xbb, _, _, _, _, 0x00,                   // CMP    byte ptr [RBX+0x2d1],0
        0x74, _,                                        // JZ
        0x48, 0x8b, 0xcb,                               // MOV    RCX,RBX
        0xe8, _, _, _, _                                // CALL   FUN_1408b1e00 (stop the update thread)
    ],
};
pub const SUBSTATE_SWITCH_STOP_CALL: usize = 80;

/// The application's per-frame function `(application, window)` (`FUN_140943f60`), on the main
/// thread: polls input, runs the application state's update (vtable slot 6) and render (slot 7),
/// then swaps buffers.
#[rustfmt::skip]
pub const APP_FRAME: Aob = Aob {
    finds: "the application's per-frame function (`FUN_140943f60`)",
    version: version::V1_15_33,
    build: || generate_aob_pattern![
        0x40, 0x53,                                     // PUSH   RBX
        0x55, 0x56, 0x57,                               // PUSH   RBP,RSI,RDI
        0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57, // PUSH   R12,R13,R14,R15
        0x48, 0x83, 0xec, _,                            // SUB    RSP,0x28
        0x48, 0x8b, 0xf2,                               // MOV    RSI,RDX (window)
        0x48, 0x8b, 0xf9,                               // MOV    RDI,RCX (application)
        0xe8, _, _, _, _,                               // CALL   FUN_14017d0a0 (clock)
        0x45, 0x33, 0xe4,                               // XOR    R12D,R12D
        0x44, 0x89, 0xa6, _, _, _, _,                   // MOV    [RSI+0x298],R12D
        0x4c, 0x8b, 0x86, _, _, _, _,                   // MOV    R8,[RSI+0x2b8]
        0x4c, 0x89, 0x86, _, _, _, _,                   // MOV    [RSI+0x2a0],R8
        0x48, 0x89, 0x86, _, _, _, _,                   // MOV    [RSI+0x2b8],RAX
        0x4c, 0x8d, 0xaf, _, _, _, _                    // LEA    R13,[RDI+0x50a8]
    ],
};

/// `c_application_state_game`'s render `(game, _, application)` (`FUN_1408b2320`, vtable slot
/// 7), on the main thread: draws the current sub-state.
#[rustfmt::skip]
pub const GAME_STATE_RENDER: Aob = Aob {
    finds: "`c_application_state_game`'s render (`FUN_1408b2320`, vtable slot 7)",
    version: version::V1_15_33,
    build: || generate_aob_pattern![
        0x40, 0x53,                                     // PUSH   RBX
        0x48, 0x83, 0xec, _,                            // SUB    RSP,0x40
        0x48, 0x89, 0x6c, 0x24, _,                      // MOV    [RSP+0x50],RBP
        0x48, 0x8b, 0xea,                               // MOV    RBP,RDX
        0x48, 0x89, 0x74, 0x24, _,                      // MOV    [RSP+0x58],RSI
        0x48, 0x8b, 0xf1,                               // MOV    RSI,RCX (game)
        0x48, 0x8b, 0x89, _, _, _, _,                   // MOV    RCX,[RCX+0x2f0] (current sub-state)
        0x48, 0x89, 0x7c, 0x24, _,                      // MOV    [RSP+0x60],RDI
        0x4c, 0x89, 0x7c, 0x24, _,                      // MOV    [RSP+0x30],R15
        0x4d, 0x8b, 0xf8,                               // MOV    R15,R8
        0x48, 0x8b, 0x86, _, _, _, _,                   // MOV    RAX,[RSI+0xce338] (simulation)
        0x48, 0x3b, 0xc8,                               // CMP    RCX,RAX
        0x75, _,                                        // JNZ
        0x80, 0xb8, _, _, _, _, 0x00                    // CMP    byte ptr [RAX+0x3b58],0
    ],
};

/// In the client step (`FUN_1408d0bf0`): the most milliseconds one call accounts for,
/// `min(now - clock, 100)`. `STEP_TIME_CAP_VALUE` is the `imm32` of `MOV R10D,100`. The same
/// register is then reused as the upper bound of the tick interval measured from the server.
#[rustfmt::skip]
pub const STEP_TIME_CAP: Aob = Aob {
    finds: "the client step's 100 ms cap on the time one call runs ticks for (in `FUN_1408d0bf0`)",
    version: version::V1_15_33,
    build: || generate_aob_pattern![
        0x2b, 0x8e, _, _, _, _,                         // SUB    ECX,[RSI+0xce650] (clock)
        0x41, 0xba, 0x64, 0x00, 0x00, 0x00,             // MOV    R10D,100
        0x45, 0x8b, 0xf2,                               // MOV    R14D,R10D
        0x41, 0x3b, 0xca,                               // CMP    ECX,R10D
        0x44, 0x0f, 0x42, 0xf1                          // CMOVC  R14D,ECX
    ],
};
pub const STEP_TIME_CAP_VALUE: usize = 8;

/// In the client step (`FUN_1408d0bf0`): the most world ticks one call runs, `min(n, 10)`.
/// `STEP_TICK_CAP_VALUE` is the `imm32` of `MOV R15D,10`.
#[rustfmt::skip]
pub const STEP_TICK_CAP: Aob = Aob {
    finds: "the client step's cap of 10 world ticks per call (in `FUN_1408d0bf0`)",
    version: version::V1_15_33,
    build: || generate_aob_pattern![
        0x41, 0xf7, 0xf0,                               // DIV    R8D (elapsed / interval)
        0x8b, 0xcf,                                     // MOV    ECX,EDI
        0x85, 0xc0,                                     // TEST   EAX,EAX
        0x0f, 0x45, 0xc8,                               // CMOVNZ ECX,EAX
        0x41, 0xbf, 0x0a, 0x00, 0x00, 0x00,             // MOV    R15D,10
        0x41, 0x3b, 0xcf,                               // CMP    ECX,R15D
        0x44, 0x0f, 0x42, 0xf9                          // CMOVC  R15D,ECX
    ],
};
pub const STEP_TICK_CAP_VALUE: usize = 12;

/// The code of [`STEP_TICK_CAP`] with the cap taken over by another mod: the swml mod Network
/// Fixes (`network_fixes`, "editor catch-up", seen in 1.18.0) replaces the `MOV R15D,10` by a
/// jump to a stub that picks the cap.
#[rustfmt::skip]
pub const STEP_TICK_CAP_TAKEN: Aob = Aob {
    finds: "another mod's change of the client step's cap of 10 world ticks per call",
    version: version::V1_15_33,
    build: || generate_aob_pattern![
        0x41, 0xf7, 0xf0,                               // DIV    R8D (elapsed / interval)
        0x8b, 0xcf,                                     // MOV    ECX,EDI
        0x85, 0xc0,                                     // TEST   EAX,EAX
        0x0f, 0x45, 0xc8,                               // CMOVNZ ECX,EAX
        0xe9, _, _, _, _,                               // JMP    stub
        0x90,                                           // NOP
        0x41, 0x3b, 0xcf,                               // CMP    ECX,R15D
        0x44, 0x0f, 0x42, 0xf9                          // CMOVC  R15D,ECX
    ],
};

// ---------------------------------------------------------------------------------------
