//! The fixed regions of a Tensix tile's L1.
//!
//! Everything that is one address for every kernel -- the image area, the movers'
//! mailboxes and lists, the kernel config block, the data arena -- is a constant
//! here, and the assertions at the bottom keep them in order and inside L1.
//! Kernels never name an address in the data arena: the caller declares what it
//! needs and the compiler places it there.

use crate::arch::blackhole::{dm, mailbox};
use crate::arch::{Arch, blackhole::Blackhole};

/// A byte range of L1, `[base, end)`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Region {
    pub name: &'static str,
    pub base: u64,
    pub end: u64,
}

impl Region {
    pub const fn contains(&self, at: u64, len: u64) -> bool {
        at >= self.base && at + len <= self.end
    }
}

/// Where the three role images (T0 unpack, T1 math, T2 pack) are linked and
/// loaded: packed against the end of the image area, each in a [`roles::SLOT`]
/// reached through its core's reset-PC override. The slots are what T0..T2's
/// default reset PCs would leave -- 16 KiB each, of which the images used about
/// half -- and the space they free goes to B's mover ([`dm::IMAGE_MAX`]), whose
/// image is above the low L1 words and reached by the jump at its hardwired
/// reset PC.
pub mod roles {

    /// One role image's slot.
    pub const SLOT: u64 = 0x2800;
    /// The end of the last slot: NC's default reset PC, where its stub lives.
    ///
    /// The value is `Arch::default_reset_pc(Core::NC)` on Blackhole, spelled as a
    /// literal because this is a `const` position and the per-core lookup is not
    /// allowed to be one; `the_role_slots_end_at_ncs_reset_pc` proves they agree.
    pub const END: u64 = 0x1_2000;
    /// The load address (and link address) of the T0, T1 and T2 role images.
    pub const BASE: [u64; 3] = [END - 3 * SLOT, END - 2 * SLOT, END - SLOT];
    const _: () = assert!(BASE[0] % 32 == 0);
}

/// The block reserved above the system area for one module's launch: the
/// programs, their launch arguments and the fan-out lists, one contiguous
/// region as in tt-metal's `HalL1MemAddrType::KERNEL_CONFIG`
/// (`tt_metal/llrt/hal/tt-1xx/blackhole/bh_hal_tensix.cpp:44,57,71`), whose
/// `default_l1_kernel_config_size` is [`KERNEL_CONFIG_MIN`].
///
/// Its base is fixed; its size is [`KERNEL_CONFIG_MIN`] or what the module
/// needs, whichever is larger. `compile` raises it per module, which is why
/// [`DATA`] below is the arena of a module that needs no more than the reserve.
pub const KERNEL_CONFIG: Region = Region {
    name: "kernel config block",
    base: mailbox::TRACE_BUFFER + mailbox::TRACE_BUFFER_BYTES,
    end: mailbox::TRACE_BUFFER + mailbox::TRACE_BUFFER_BYTES + KERNEL_CONFIG_MIN,
};

/// tt-metal's reserved program block: `default_l1_kernel_config_size` is
/// `69 * 1024` bytes (`bh_hal_tensix.cpp:44`). tt-metal raises it when a
/// program does not fit, shrinking its `DEFAULT_UNRESERVED` arena by the same
/// amount; `compile` does the same with [`DATA`].
pub const KERNEL_CONFIG_MIN: u64 = 69 * 1024;

/// The data arena: every kernel's operands, results, staging and circular
/// buffers, placed by the planner.
///
/// This is the smallest arena: a module whose program block is exactly
/// [`KERNEL_CONFIG_MIN`] starts its rings here. A module whose programs do not
/// fit moves its own arena up by the difference, so the rings always begin at
/// its `program_end` (the top of its block).
pub const DATA: Region = Region {
    name: "data arena",
    base: KERNEL_CONFIG.end,
    end: Blackhole::L1_SIZE,
};

/// RISCV NC's mover image (`dm::nc`), in what was the free L1 between B's
/// mover area and the data arena.
pub const NC_IMAGE: Region = Region {
    name: "NC mover image",
    base: dm::nc::IMAGE_BASE,
    end: dm::nc::IMAGE_BASE + dm::nc::IMAGE_MAX,
};

/// Whether a program of `bytes` may be placed at `at`: above the system block
/// and inside L1.
///
/// This is the bound a launch message and a mover `KERNEL` entry can be held
/// to. It cannot be tighter than L1, because the program block is sized per
/// module (`Module::program_end`); the compiler keeps text out of the arena,
/// and the firmware only knows the address. tt-metal's bound is the same kind
/// of region: `MEM_MAX_KERNEL_SIZE` is everything above `MEM_MAP_END`
/// (`dev_mem_map.h:79-80`).
pub const fn program_fits(at: u64, bytes: u64) -> bool {
    at >= KERNEL_CONFIG.base && at + bytes <= Blackhole::L1_SIZE
}

const _: () = assert!(DATA.base % crate::arch::blackhole::dram::ALIGN == 0);
const _: () = assert!(KERNEL_CONFIG.base % crate::arch::blackhole::dram::ALIGN == 0);
const _: () = assert!(roles::BASE[0] == dm::IMAGE_BASE + dm::IMAGE_MAX);
const _: () = assert!(NC_IMAGE.end <= DATA.base);
const _: () = assert!(DATA.end == Blackhole::L1_SIZE);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tensix::Core;

    /// The role slots end where NC starts, which is a per-core lookup and so
    /// cannot be a `const`: the literal in [`roles::END`] is checked against the
    /// architecture here instead.
    #[test]
    fn the_role_slots_end_at_ncs_reset_pc() {
        assert_eq!(
            Blackhole::default_reset_pc(Core::NC),
            Ok(roles::END as u32),
            "roles::END must be NC's default reset PC"
        );
    }
}
