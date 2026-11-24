//! The L1 contract between host and firmware.
//!
//! Both sides compile against this module — the host to poll, the firmware to
//! publish — so the layout cannot drift between them. That is the whole reason
//! `tt-isa` is `no_std` with no dependencies: it is the one crate both targets
//! can share.
//!
//! The mailbox sits at 128 KiB into L1, immediately above the images, the way
//! tt-metal packs its system reservations at the bottom of L1 (`MEM_MAP_END`,
//! `dev_mem_map.h`): the whole low block is system-owned and the kernel config
//! block and the data arena follow it.

/// Byte offset of the mailbox within a tile's L1.
pub mod guard;

use crate::arch::{Arch, blackhole::Blackhole};

/// First byte past the image area: B's mover image, the three role slots and
/// NC's image fill `0..MAILBOX_BASE` (`crate::arch::blackhole::l1`).
pub const MAILBOX_BASE: u64 = 0x0002_0000;

/// Offsets of the words the firmware runtime itself writes, from whichever base
/// the image was linked with: [`MAILBOX_BASE`] for Tensix images,
/// [`crate::arch::blackhole::eth::MAILBOX_BASE`] for the Ethernet one.
pub mod offset {
    pub const STATUS: u64 = 0x00;
    pub const HEARTBEAT: u64 = 0x04;
    pub const PANIC_CODE: u64 = 0x08;
    pub const RESULT: u64 = 0x0C;
}

/// Firmware liveness and status. See [`status`].
pub const STATUS: u64 = MAILBOX_BASE + offset::STATUS;
/// Monotonically incrementing counter, the heartbeat proper.
pub const HEARTBEAT: u64 = MAILBOX_BASE + offset::HEARTBEAT;
/// Set alongside [`status::PANICKED`] to say where.
pub const PANIC_CODE: u64 = MAILBOX_BASE + offset::PANIC_CODE;
/// Where a computation leaves its answer.
pub const RESULT: u64 = MAILBOX_BASE + offset::RESULT;
/// Second result word, for results wider than 32 bits.
pub const RESULT_HI: u64 = MAILBOX_BASE + 0x10;
/// First operand, written by the host before the core is released.
pub const OPERAND_A: u64 = MAILBOX_BASE + 0x14;
/// Second operand.
pub const OPERAND_B: u64 = MAILBOX_BASE + 0x18;
/// Which Tensix thread the running core drives: 0 for T0, 1 for T1, 2 for T2.
///
/// Written by the host because the core cannot work it out: `mhartid` reads zero
/// on every core and `misa` lies, so identity comes from outside or from the
/// build, never from a CSR.
pub const THREAD_INDEX: u64 = MAILBOX_BASE + 0x1C;
/// Requested `RISC_DEST_ACCESS_CTRL_SEC*.fmt`, so a test can vary it.
pub const DST_ACCESS_FMT: u64 = MAILBOX_BASE + 0x20;

/// How many instruction words the host has staged at [`PROGRAM_ADDR`].
pub const PROGRAM_LEN: u64 = MAILBOX_BASE + 0x24;
/// How many `Dst` rows the firmware should copy to [`DUMP`] afterwards.
pub const DUMP_ROW_COUNT: u64 = MAILBOX_BASE + 0x28;
/// First `Dst` row to copy.
pub const DUMP_ROW_FIRST: u64 = MAILBOX_BASE + 0x2C;

/// Non-zero: the firmware records its progress through the tile's timestamper
/// (`tensix::timestamper`), which the host has configured. Zero on the
/// simulator, whose timestamper support is probed separately.
pub const TRACE: u64 = MAILBOX_BASE + 0x30;

/// Non-zero `n`: after every `n` instruction words pushed, the firmware waits
/// for the coprocessor to retire everything it has pushed so far. Zero: it
/// never does.
///
/// Silicon needs no flow control -- a push into a full FIFO stalls the pushing
/// core until there is room (`PushTensixInstruction.md:11`). ttsim does not
/// model that stall: the push is fatal (`tensix_push_inst_fifo: pipe N inst
/// fifo full`, divergence row 55), and a thread blocked on another -- an
/// unpacker waiting for the Matrix Unit to hand a bank back -- reaches it as
/// soon as it gets more than a FIFO's depth ahead. The register the page offers
/// for watching the FIFO, `RISCV_DEBUG_REG_INSTRN_BUF_STATUS`, is refused by
/// ttsim too, so the window uses Manual TTSync, which it does model. The host
/// sets [`SIM_PUSH_WINDOW`] on the simulator and zero on silicon.
///
/// Waiting for the thread's own pushes to retire cannot deadlock a correct
/// schedule: every instruction already pushed depends only on instructions the
/// other threads push before theirs, in program order.
pub const PUSH_WINDOW: u64 = MAILBOX_BASE + 0x34;

/// The launch's go signal: the host writes a new non-zero value after the
/// launch message (text, length, args) is in place. The resident runner waits
/// for a value different from the one it last acknowledged, runs the named
/// program, and writes the value to [`ACK`] -- tt-metal's `go_msg` GO/DONE.
/// Zero: nothing to run.
pub const GENERATION: u64 = MAILBOX_BASE + 0x38;
/// The last [`GENERATION`] the resident runner finished. The host waits on this
/// rather than on [`STATUS`], which a resident runner leaves at `DONE` between
/// runs.
pub const ACK: u64 = MAILBOX_BASE + 0x3C;

/// The program's first word: an L1 address in the kernel config block
/// (`crate::arch::blackhole::l1::KERNEL_CONFIG`), placed there by the host and named, with
/// [`PROGRAM_LEN`], by whoever starts the run -- the host, or the data mover's
/// `KERNEL` entry (`crate::arch::blackhole::dm::op::KERNEL`). There is no fixed slot: the runner
/// refuses a zero address, or one outside the cache region. This is tt-metal's
/// `kernel_text_offset`: the launch message names the text, it does not carry
/// it.
pub const PROGRAM_ADDR: u64 = MAILBOX_BASE + 0x40;

/// The [`PUSH_WINDOW`] the host uses on the simulator: well under the 28
/// instructions the first frontend FIFO holds (`PushTensixInstruction.md:15`).
pub const SIM_PUSH_WINDOW: u32 = 16;

/// Non-zero: before pushing, the runner releases every Tensix semaphore a
/// thread may be blocked on, from the RISC-V side
/// (`crate::arch::BlackholeSpecials::semaphore_access`): posting each that reads
/// zero, round after round. A thread left in `SEMWAIT` by a failed kernel
/// survives the backend reset (divergence row 65), and a reset program pushed
/// behind it would queue forever; a semaphore post by the RISC-V core does not
/// queue behind anything. Set by the host's tile reset on silicon only.
pub const UNWEDGE: u64 = MAILBOX_BASE + 0x44;

/// Non-zero: [`MOP_CFG`] holds this role's MOP Expander configuration, which
/// the runner loads before pushing. Zero: the expander is left as it is.
pub const MOP_CFG_VALID: u64 = MAILBOX_BASE + 0x48;

/// The nine `MopCfg` words, written to the thread's `TENSIX_MOP_CFG_BASE` once
/// its expander is idle.
pub const MOP_CFG: u64 = MAILBOX_BASE + 0x4C;

/// The arguments base an executor hands its program in `a0`: the launch's
/// `u32` array in L1. tt-metal's launch message carries the same word
/// (`rta_l1_base`, `firmware_common.h`).
pub const ARGS: u64 = MAILBOX_BASE + 0x70;

/// Which processors the launch enables, one bit each, in tt-metal's
/// `TensixProcessorTypes` order: B is bit 0, NC bit 1, T0/T1/T2 bits 2..4
/// (`kernel_config_msg_t::enables`).
///
/// RISCV B reads this word: it dispatches the launch to every enabled
/// subordinate, then joins them. Only B's copy is read.
pub const ENABLES: u64 = MAILBOX_BASE + 0x74;

/// Total size the firmware may assume is its own.
pub const MAILBOX_SIZE: u64 = 0x78;

/// The word a launch's host-to-device barrier writes and reads back, tt-metal's
/// `l1_membar` (`LocalChip::l1_membar` -> `insert_host_to_device_barrier`,
/// `local_chip.cpp:472-508`).
///
/// No core reads it, and no other host word is here: it is the word immediately
/// after the header the firmware owns ([`MAILBOX_SIZE`]), so a header that grows
/// into it fails the build rather than silently overwriting the barrier. It
/// exists so that every L1 write the host made before it — the program, the
/// mailbox words, the arguments — has reached the tile before the generation
/// that starts a core is written: with write-combined window mappings a store
/// can still be sitting in the host's buffer when the next one leaves.
pub const BARRIER: u64 = MAILBOX_BASE + 0x7C;

/// A program's block repeats: with [`loops::LOOPED`] set in its length
/// ([`PROGRAM_LEN`], a `KERNEL` entry's), the program's first word is how
/// many entries follow ([`loops::entry`], at most [`loops::MAX`]), and the
/// code after them; the test corpus's pusher expands each `[start, start +
/// len)` of the code `count` times where it is stored once -- how an SFPU row
/// loop too long for the replay buffer's 32 instructions is pushed
/// without being unrolled. Metadata stored with the program, not instructions:
/// it travels with the program through the program cache and a `KERNEL` entry.
/// A compiler no longer emits it: its loops are RISC-V branches.
pub mod loops {
    /// Set in a program length: a loop header leads the program.
    pub const LOOPED: u32 = 1 << 31;
    /// Entries a program may have.
    pub const MAX: usize = 4;
    /// Bits of each field: `start` in 0..13, `len` in 13..25, `count - 1` in
    /// 25..32.
    pub const START_BITS: u32 = 13;
    pub const LEN_BITS: u32 = 12;
    pub const COUNT_BITS: u32 = 7;

    /// `[start, start + len)` pushed `count` times: `None` if a field does not
    /// fit (`start < 8192`, `1 <= len < 4096`, `1 <= count <= 128`).
    pub const fn entry(start: u32, len: u32, count: u32) -> Option<u32> {
        if start >= 1 << START_BITS
            || len == 0
            || len >= 1 << LEN_BITS
            || count == 0
            || count > 1 << COUNT_BITS
        {
            return None;
        }
        Some(start | (len << START_BITS) | ((count - 1) << (START_BITS + LEN_BITS)))
    }

    /// `(start, len, count)` of an [`entry`].
    pub const fn decode(e: u32) -> (u32, u32, u32) {
        (
            e & ((1 << START_BITS) - 1),
            (e >> START_BITS) & ((1 << LEN_BITS) - 1),
            (e >> (START_BITS + LEN_BITS)) + 1,
        )
    }
}

/// Where the host points the timestamper's event buffer, 1024 events. Sized
/// for a profiled list (`trace`): the mover records two events per list entry
/// or record, never per expanded move, and each role three per run, so a full
/// list of records with a kernel apiece fits. Programs live above it in the
/// kernel config block (`crate::arch::blackhole::l1::KERNEL_CONFIG`), named by
/// their launch message, not staged in a mailbox (tt-metal's
/// `kernel_text_offset`).
pub const TRACE_BUFFER: u64 = MAILBOX_BASE + 0x1_C000;
/// Bytes in [`TRACE_BUFFER`].
pub const TRACE_BUFFER_BYTES: u64 = 1024 * crate::tensix::TIMESTAMP_EVENT_BYTES;

/// What the firmware traces. A token is 29 bits: the event in bits 0..8, its
/// source in bits 8..12 (a Tensix thread's role runner, or the data mover),
/// and a detail in bits 12..29 (for the mover, the entry's op or record
/// kind). A role's tokens have no detail, so `token >> 8` is still its thread.
pub mod trace {
    /// The firmware has read its mailbox and is about to push.
    pub const START: u32 = 1;
    /// The last instruction word has been pushed.
    pub const PUSHED: u32 = 2;
    /// The coprocessor has retired the program.
    pub const RETIRED: u32 = 3;
    /// A resident runner saw a new generation, before reading its launch
    /// message. Only on a resident run after the first.
    pub const WOKE: u32 = 4;
    /// A resident runner acknowledged its generation (`Dst` dumped, `DONE`
    /// about to be stored).
    pub const ACKED: u32 = 5;

    /// The data mover (`crate::arch::blackhole::dm`) began a list.
    pub const LIST_BEGIN: u32 = 16;
    /// The data mover finished a list, every move in it landed.
    pub const LIST_END: u32 = 17;
    /// The mover began a list entry or op record; the detail is its op
    /// (`crate::arch::blackhole::dm::op`) or record kind (`crate::arch::blackhole::dm::record`).
    pub const ENTRY_BEGIN: u32 = 18;
    /// The mover finished the entry or record it last began. Moves it issued
    /// may still be in flight: only a `KERNEL`, `WAIT` or `COMPUTE` entry, and
    /// the list's end, wait for them.
    pub const ENTRY_END: u32 = 19;
    /// The mover posted a `KERNEL`'s generation to the three roles; the
    /// detail is the generation.
    pub const KICK: u32 = 20;
    /// The mover saw all three roles acknowledge the generation it last
    /// posted.
    pub const ROLES_DONE: u32 = 21;
    /// Requests of the list just ended waited for room under the in-flight
    /// cap (`crate::arch::blackhole::noc::niu::InFlight`); the detail is the cycles they
    /// waited in all, saturated at [`DETAIL_MAX`]. One per list, after its
    /// `LIST_END`, and only when something waited.
    pub const THROTTLE: u32 = 22;

    /// The source of the data mover's events. Role runners use their Tensix
    /// thread, 0..3.
    pub const MOVER: u32 = 3;

    /// Bits a detail may use.
    pub const DETAIL_MAX: u32 = (1 << 17) - 1;

    /// The token for `event` on `thread`.
    pub const fn token(thread: u32, event: u32) -> u32 {
        (thread << 8) | event
    }

    /// The token for `event` from `source` with `detail` (masked to
    /// [`DETAIL_MAX`]).
    pub const fn token_with(source: u32, event: u32, detail: u32) -> u32 {
        ((detail & DETAIL_MAX) << 12) | ((source & 0xf) << 8) | (event & 0xff)
    }

    /// `(source, event)` from a token.
    pub const fn split(token: u32) -> (u32, u32) {
        ((token >> 8) & 0xf, token & 0xff)
    }

    /// The detail of a token.
    pub const fn detail(token: u32) -> u32 {
        token >> 12
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn tokens_round_trip_and_fit_29_bits() {
            let t = token_with(MOVER, ENTRY_BEGIN, 0x12);
            assert_eq!(split(t), (MOVER, ENTRY_BEGIN));
            assert_eq!(detail(t), 0x12);
            assert!(token_with(0xf, 0xff, DETAIL_MAX) < 1 << 29);
            // A role's token is what it always was.
            assert_eq!(token(2, RETIRED), token_with(2, RETIRED, 0));
            assert_eq!(split(token(2, RETIRED)), (2, RETIRED));
        }
    }
}

/// A loose upper bound on the instructions a role program may hold. The
/// authoritative check is that the program's range lies inside L1 above the
/// system block ([`crate::arch::blackhole::l1::program_fits`]), which is what
/// bounds a program the way tt-metal's L1 program region does
/// (`MEM_MAX_KERNEL_SIZE` is 1497 KiB on Blackhole, `dev_mem_map.h:79-80`); a
/// fixed slot would cap a role far below that, and a kernel that loops over its
/// work needs no such cap.
///
/// It is a **constant, not a format field**: a record's `H_PROG_WORDS`, the
/// launch message's `PROGRAM_LEN` and the RISC-V `words` are all `u32`, so
/// nothing truncates above 65536. The value is the whole of L1 in words; the
/// system block above which a program is placed shaves a little off the true
/// maximum, and [`crate::arch::blackhole::l1::program_fits`] rejects what does
/// not fit. 65536 words (256 KiB) was smaller than tt-metal's own 1497 KiB
/// region and refused a 384 KiB straight-line body the compiler places and the
/// firmware stages without trouble.
pub const MAX_WORDS: u32 = (crate::arch::blackhole::Blackhole::L1_SIZE / 4) as u32;

/// Where the firmware copies `Dst` rows for the host to read.
///
/// `Dst` is not reachable over the NoC, so this is the only way a host sees a
/// compute result. Sixteen 32-bit datums per row.
pub const DUMP: u64 = MAILBOX_BASE + 0x2000;
/// Most `Dst` rows a run may copy out.
pub const DUMP_MAX_ROWS: u32 = 16;
/// Datums in one `Dst` row.
pub const DUMP_ROW_WORDS: u32 = 16;

/// Byte offset of `Dst` row `row`, datum `column`, within [`DUMP`].
pub const fn dump_offset(row: u32, column: u32) -> u64 {
    DUMP + ((row * DUMP_ROW_WORDS + column) as u64) * 4
}

// Compile-time rather than a test: if the mailbox ever moved past the end of L1,
// every access to it would be out of bounds, and that should stop the build rather
// than fail a test run.
const _: () = assert!(MAILBOX_BASE + MAILBOX_SIZE <= Blackhole::L1_SIZE);
const _: () = assert!(dump_offset(DUMP_MAX_ROWS - 1, DUMP_ROW_WORDS - 1) + 4 <= Blackhole::L1_SIZE);
// The launch-message words have to stay inside the mailbox the firmware owns.
const _: () = assert!(DUMP_ROW_FIRST + 4 <= MAILBOX_BASE + MAILBOX_SIZE);
const _: () = assert!(TRACE + 4 <= MAILBOX_BASE + MAILBOX_SIZE);
const _: () = assert!(PUSH_WINDOW + 4 <= MAILBOX_BASE + MAILBOX_SIZE);
const _: () = assert!(ACK + 4 <= MAILBOX_BASE + MAILBOX_SIZE);
const _: () = assert!(PROGRAM_ADDR + 4 <= MAILBOX_BASE + MAILBOX_SIZE);
const _: () = assert!(ENABLES + 4 <= MAILBOX_BASE + MAILBOX_SIZE);
const _: () = assert!(ARGS + 4 <= MAILBOX_BASE + MAILBOX_SIZE);
const _: () = assert!(UNWEDGE + 4 <= MOP_CFG_VALID);
const _: () = assert!(MOP_CFG + 9 * 4 <= MAILBOX_BASE + MAILBOX_SIZE);
const _: () = assert!(TRACE_BUFFER + TRACE_BUFFER_BYTES <= Blackhole::L1_SIZE);
const _: () = assert!(TRACE_BUFFER % 16 == 0);
// The barrier word is the host's, in the free part of the mailbox page.
const _: () = assert!(BARRIER % 4 == 0);
const _: () = assert!(BARRIER >= MAILBOX_BASE + MAILBOX_SIZE);
const _: () = assert!(BARRIER + 4 <= DUMP);

/// One mailbox per Tensix thread, for the three-role datapath.
///
/// tt-metal's LLK splits a kernel across the three Tensix threads -- thread 0
/// unpacks, thread 1 does math, thread 2 packs -- and so does the role harness,
/// because much of the coprocessor's state is per thread and some of it is tied
/// to a role by the hardware (`UNPACR` counts with thread 0's ADCs; see
/// `docs/learnings/ttsim-divergence.md` row 45). Each role image runs its own program and
/// reports through its own mailbox, laid out like the single-core one above:
/// the same offsets, from a per-thread base.
pub mod launch {
    use crate::arch::Arch;
    use crate::arch::blackhole::Blackhole;

    /// First role launch mailbox, clear of the single-core mailbox and its dump.
    pub const BASE: u64 = super::MAILBOX_BASE + 0xA000;
    /// Distance between launch mailboxes: room for the message and the dump.
    pub const STRIDE: u64 = 0x4000;

    /// [`super::ENABLES`] bit for RISCV B.
    pub const ENABLE_B: u32 = 1 << 0;
    /// [`super::ENABLES`] bit for RISCV NC.
    pub const ENABLE_NC: u32 = 1 << 1;
    /// [`super::ENABLES`] bit for Tensix thread 0.
    pub const ENABLE_T0: u32 = 1 << 2;
    /// [`super::ENABLES`] bit for Tensix thread 1.
    pub const ENABLE_T1: u32 = 1 << 3;
    /// [`super::ENABLES`] bit for Tensix thread 2.
    pub const ENABLE_T2: u32 = 1 << 4;
    /// Every processor.
    pub const ENABLE_ALL: u32 = ENABLE_B | ENABLE_NC | ENABLE_T0 | ENABLE_T1 | ENABLE_T2;

    /// The mailbox of the role that runs on Tensix thread `thread` (0, 1 or 2).
    #[derive(Copy, Clone, Debug, Eq, PartialEq)]
    pub struct Mailbox {
        base: u64,
    }

    impl Mailbox {
        /// The single-core mailbox at [`super::MAILBOX_BASE`], which has the
        /// same layout.
        pub const fn single_core() -> Mailbox {
            Mailbox {
                base: super::MAILBOX_BASE,
            }
        }
        /// The mailbox of the core that launches programs on RISCV B.
        pub const fn b() -> Mailbox {
            Mailbox::single_core()
        }
        pub const fn of(thread: u32) -> Mailbox {
            assert!(thread < 3, "there are three Tensix threads");
            Mailbox {
                base: BASE + thread as u64 * STRIDE,
            }
        }
        /// RISCV NC's mailbox, the fourth launch mailbox.
        pub const fn nc() -> Mailbox {
            Mailbox {
                base: BASE + 3 * STRIDE,
            }
        }
        pub const fn base(self) -> u64 {
            self.base
        }
        pub const fn status(self) -> u64 {
            self.base + (super::STATUS - super::MAILBOX_BASE)
        }
        pub const fn panic_code(self) -> u64 {
            self.base + (super::PANIC_CODE - super::MAILBOX_BASE)
        }
        pub const fn unwedge(self) -> u64 {
            self.base + (super::UNWEDGE - super::MAILBOX_BASE)
        }
        pub const fn mop_cfg_valid(self) -> u64 {
            self.base + (super::MOP_CFG_VALID - super::MAILBOX_BASE)
        }
        /// Word `k` (0..9) of [`super::MOP_CFG`].
        pub const fn mop_cfg(self, k: u32) -> u64 {
            assert!(k < 9, "MopCfg is nine words");
            self.base + (super::MOP_CFG - super::MAILBOX_BASE) + 4 * k as u64
        }
        pub const fn thread_index(self) -> u64 {
            self.base + (super::THREAD_INDEX - super::MAILBOX_BASE)
        }
        pub const fn dst_access_fmt(self) -> u64 {
            self.base + (super::DST_ACCESS_FMT - super::MAILBOX_BASE)
        }
        pub const fn program_len(self) -> u64 {
            self.base + (super::PROGRAM_LEN - super::MAILBOX_BASE)
        }
        pub const fn dump_row_count(self) -> u64 {
            self.base + (super::DUMP_ROW_COUNT - super::MAILBOX_BASE)
        }
        pub const fn dump_row_first(self) -> u64 {
            self.base + (super::DUMP_ROW_FIRST - super::MAILBOX_BASE)
        }
        pub const fn trace(self) -> u64 {
            self.base + (super::TRACE - super::MAILBOX_BASE)
        }
        pub const fn push_window(self) -> u64 {
            self.base + (super::PUSH_WINDOW - super::MAILBOX_BASE)
        }
        pub const fn generation(self) -> u64 {
            self.base + (super::GENERATION - super::MAILBOX_BASE)
        }
        pub const fn ack(self) -> u64 {
            self.base + (super::ACK - super::MAILBOX_BASE)
        }
        pub const fn program_addr(self) -> u64 {
            self.base + (super::PROGRAM_ADDR - super::MAILBOX_BASE)
        }
        /// The arguments base for a program called with `a0`.
        pub const fn args(self) -> u64 {
            self.base + (super::ARGS - super::MAILBOX_BASE)
        }
        /// The [`super::ENABLES`] word: which processors this launch starts.
        pub const fn enables(self) -> u64 {
            self.base + (super::ENABLES - super::MAILBOX_BASE)
        }
        /// Where an executor leaves the program's return value.
        pub const fn result(self) -> u64 {
            self.base + (super::RESULT - super::MAILBOX_BASE)
        }
        pub const fn dump_offset(self, row: u32, column: u32) -> u64 {
            self.base + (super::dump_offset(row, column) - super::MAILBOX_BASE)
        }
    }

    // The last role's dump must stay inside L1.
    const _: () = assert!(
        Mailbox::of(2).dump_offset(super::DUMP_MAX_ROWS - 1, super::DUMP_ROW_WORDS - 1) + 4
            <= Blackhole::L1_SIZE
    );
    // The launch mailboxes end before the trace buffer begins.
    const _: () = assert!(BASE + 4 * STRIDE <= super::TRACE_BUFFER);
    const _: () =
        assert!(super::dump_offset(super::DUMP_MAX_ROWS, 0) - super::MAILBOX_BASE <= STRIDE);
}

/// Values written to [`STATUS`].
///
/// Distinctive constants rather than small integers, so that a zero, a stale
/// value, or a misaddressed read is never mistaken for a real status. L1 contents
/// are undefined before firmware runs.
pub mod status {
    /// Firmware reached `_start` and finished its prologue.
    pub const RUNNING: u32 = 0x5747_0001;
    /// Firmware completed its work; [`super::RESULT`] is valid.
    pub const DONE: u32 = 0x5747_0002;
    /// Firmware panicked; [`super::PANIC_CODE`] says where.
    ///
    /// `ebreak` halts the core and needs an external agent to resume it, so it
    /// cannot back Rust's panic path. Publishing a status word and spinning is what
    /// replaces it.
    pub const PANICKED: u32 = 0x5747_DEAD;
}

/// Identifies the panic site. Kept small and hand-assigned: formatting a message
/// on a core with no allocator and 4 KiB of stack is not worth the code size.
pub mod panic_code {
    /// `panic!` was reached in firmware code.
    pub const EXPLICIT: u32 = 1;
    /// A checked arithmetic operation or bounds check failed.
    pub const ARITHMETIC: u32 = 2;
    /// Instruction gathering was still on after the firmware turned it off:
    /// reading `cfg0` back showed `DisTriscCache` clear
    /// (`tt_firmware::disable_gathering`).
    pub const GATHERING_STILL_ON: u32 = 3;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mailbox_clears_every_default_reset_pc() {
        use crate::arch::Arch;
        use crate::arch::blackhole::Blackhole;

        for core in crate::tensix::Core::BLACKHOLE {
            let pc = Blackhole::default_reset_pc(core).expect("a Blackhole core");
            assert!(
                (pc as u64) < MAILBOX_BASE,
                "{} starts at {pc:#x}, which collides with the mailbox",
                core.name(),
            );
        }
    }

    #[test]
    fn the_mailboxes_do_not_overlap_and_their_dumps_stay_in_l1() {
        let all = [
            launch::Mailbox::single_core(),
            launch::Mailbox::nc(),
            launch::Mailbox::of(0),
            launch::Mailbox::of(1),
            launch::Mailbox::of(2),
        ];
        for (i, a) in all.iter().enumerate() {
            assert!(a.dump_offset(DUMP_MAX_ROWS - 1, DUMP_ROW_WORDS - 1) < TRACE_BUFFER);
            for b in &all[i + 1..] {
                assert!(
                    a.base() + launch::STRIDE <= b.base() || b.base() + launch::STRIDE <= a.base()
                );
            }
        }
    }

    #[test]
    fn loop_entries_round_trip_and_refuse_what_does_not_fit() {
        for (s, l, c) in [(0, 1, 1), (8191, 4095, 128), (17, 295, 32), (3, 300, 64)] {
            assert_eq!(loops::decode(loops::entry(s, l, c).unwrap()), (s, l, c));
        }
        for (s, l, c) in [
            (8192, 1, 1),
            (0, 0, 1),
            (0, 4096, 1),
            (0, 1, 0),
            (0, 1, 129),
        ] {
            assert_eq!(loops::entry(s, l, c), None, "{s} {l} {c}");
        }
    }

    #[test]
    fn status_values_are_distinct_and_not_plausible_garbage() {
        let all = [status::RUNNING, status::DONE, status::PANICKED];
        for (i, a) in all.iter().enumerate() {
            assert_ne!(*a, 0, "zero is what uninitialised L1 may read as");
            assert_ne!(*a, u32::MAX, "all-ones is what an absent device reads as");
            for b in &all[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }
}
