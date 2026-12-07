// Copyright (c) 2023-2024 Wavelet Lab
// SPDX-License-Identifier: MIT
//
// Transcribed from `pcie_uram_driver_if.h` (vendored under
// `devices/vendor/libusdr/lib/lowlevel/pcie_uram/`), dual-licensed (GPL-2.0 WITH
// Linux-syscall-note) OR MIT; taken under MIT. The oracle checks every size, offset and
// opcode here against that header.

//! The `usdr_pcie_uram` driver's ioctl structures and request codes.
//!
//! The driver has no 32-bit compatibility layer and these structures carry pointers and
//! `off_t`/`size_t`, so only 64-bit targets are supported.

use rustix::ioctl::{Opcode, opcode};

#[cfg(not(target_pointer_width = "64"))]
compile_error!("usdr_pcie_uram's ioctl structures are laid out for 64-bit userspace only");

/// The ioctl group (`PCIE_DRIVER_MAGIC`).
const MAGIC: u8 = 0xdd;

/// Most SPI cores a layout describes (`MAX_SPI_COUNT`).
pub(crate) const MAX_SPI: usize = 8;
/// Most I2C cores (`MAX_I2C_COUNT`).
pub(crate) const MAX_I2C: usize = 4;
/// Most indexed register spaces (`MAX_INDEXED_SPACES`).
pub(crate) const MAX_INDEXED: usize = 4;
/// Most DMA streams (`MAX_STREAM_COUNT`).
pub(crate) const MAX_STREAMS: usize = 16;
/// Most interrupt FIFOs (`MAX_MEMORY_COUNT`).
pub(crate) const MAX_FIFOS: usize = 4;

/// `struct pcie_driver_uuid`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Uuid {
    /// Board identifier returned by the driver for comparison with the expected layout.
    pub(crate) id: [u8; 16],
}

/// `struct pcie_driver_devlayout`: the board's cores and their interrupts, which the
/// driver needs to service SPI, I2C and DMA.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct DevLayout {
    /// Number of populated entries in the SPI arrays.
    pub(crate) spi_cnt: u32,

    /// Number of populated entries in the I2C arrays.
    pub(crate) i2c_cnt: u32,

    /// Number of indexed register windows described below.
    pub(crate) idx_regsp_cnt: u32,

    /// Number of gateware interrupt lines.
    pub(crate) interrupt_count: u32,

    /// Interrupt core type code, left at zero by this transport.
    pub(crate) interrupt_core: u32,

    /// Interrupt routing register address.
    pub(crate) interrupt_base: u32,

    /// Number of DMA streams described below.
    pub(crate) streams_count: u32,

    /// Number of interrupt FIFOs, zero for the supported layout.
    pub(crate) intfifo_count: u32,

    /// Starting register for each SPI core.
    pub(crate) spi_base: [u32; MAX_SPI],

    /// Hardware type code for each SPI core.
    pub(crate) spi_core: [u32; MAX_SPI],

    /// Interrupt line raised by each SPI core.
    pub(crate) spi_int_number: [u32; MAX_SPI],

    /// Starting register for each I2C core.
    pub(crate) i2c_base: [u32; MAX_I2C],

    /// Hardware type code for each I2C core.
    pub(crate) i2c_core: [u32; MAX_I2C],

    /// Interrupt line raised by each I2C core.
    pub(crate) i2c_int_number: [u32; MAX_I2C],

    /// Index register address for each window. The next register carries the data.
    pub(crate) idx_regsp_base: [u32; MAX_INDEXED],

    /// First virtual register address reached through each window.
    pub(crate) idx_regsp_vbase: [u32; MAX_INDEXED],

    /// First configuration register in each stream’s indexed window.
    pub(crate) stream_cfg_base: [u32; MAX_STREAMS],

    /// Register used to acknowledge released buffers for each stream.
    pub(crate) stream_cnf_base: [u32; MAX_STREAMS],

    /// Hardware type code for each DMA stream.
    pub(crate) stream_core: [u32; MAX_STREAMS],

    /// Capability word describing the permitted DMA buffer sizes and counts for each stream.
    pub(crate) stream_cap: [u32; MAX_STREAMS],

    /// Interrupt line raised by each DMA stream.
    pub(crate) stream_int_number: [u32; MAX_STREAMS],

    /// Interrupt FIFO addresses, unused by this transport.
    pub(crate) intfifo_uaddr: [u32; MAX_FIFOS],

    /// Interrupt FIFO lengths, unused by this transport.
    pub(crate) intfifo_length: [u32; MAX_FIFOS],

    /// Interrupt FIFO flags, unused by this transport.
    pub(crate) intfifo_flags: [u32; MAX_FIFOS],

    /// Hardware type code of the event bucket.
    pub(crate) bucket_core: u32,

    /// Event bucket register address.
    pub(crate) bucket_base: u32,

    /// Number of event buckets. This transport supplies one.
    pub(crate) bucket_count: u32,

    /// Event the driver reports as readable to poll callers.
    pub(crate) poll_event_rd: i32,

    /// Event the driver reports as writable to poll callers.
    pub(crate) poll_event_wr: i32,
}

/// `struct pcie_driver_spi32`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Spi32 {
    /// Bus selection passed to the driver.
    pub(crate) buscfg: u32,

    /// Word shifted out, overwritten by the word shifted in.
    pub(crate) dw_io: u32,
}

/// `struct pcie_driver_si2c`. The trailing pointers are for transfers over eight bytes,
/// which the uSDR's I2C core does not allow; they stay null.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct Si2c {
    /// Packed core, bus and device address. This transport uses core zero.
    pub(crate) addr: u32,

    /// Number of bytes to write before reading.
    pub(crate) wcnt: u32,

    /// Number of bytes requested in the read phase.
    pub(crate) rcnt: u32,

    /// Inline bytes sent to the device, starting at index zero.
    pub(crate) wrb: [u8; 8],

    /// Inline bytes received from the device, starting at index zero.
    pub(crate) rdb: [u8; 8],

    /// External write buffer for longer transfers, null for this transport.
    pub(crate) wrb_p: *mut core::ffi::c_void,

    /// External read buffer for longer transfers, null for this transport.
    pub(crate) rdb_p: *mut core::ffi::c_void,
}

/// `enum sdma_stream_type`: `STREAM_MMAPED`, the buffers mapped into userspace.
pub(crate) const STREAM_MMAPED: u32 = 0;

/// `struct pcie_driver_sdma_conf`. `off_t` and `size_t` are 64-bit here.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SdmaConf {
    /// Buffer access mode. This transport requests memory-mapped buffers.
    pub(crate) kind: u32,

    /// Driver stream number to configure.
    pub(crate) sno: u32,

    /// Number of DMA buffers requested.
    pub(crate) dma_bufs: u32,

    /// Block size in bytes, read back after configuration.
    pub(crate) dma_buf_sz: u32,

    /// File offset of the first buffer mapping, returned by the driver.
    pub(crate) out_vma_off: i64,

    /// Combined mapping length in bytes, returned by the driver.
    pub(crate) out_vma_length: u64,
}

/// `struct pcie_driver_woa_oob`: a DMA wait's stream and timeout in, out-of-band records
/// out.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct WaitOob {
    /// `(timeout_ms << 8) | stream`.
    pub(crate) streamnoto: u32,

    /// The record buffer's length in; the bytes written out.
    pub(crate) ooblength: u32,

    /// Destination for the records returned by the wait.
    pub(crate) oobdata: *mut core::ffi::c_void,
}

/// `PCIE_DRIVER_GET_UUID`.
pub(crate) const GET_UUID: Opcode = opcode::read::<Uuid>(MAGIC, 0);
/// `PCIE_DRIVER_CLAIM`: also resets the driver's cached I2C address table.
pub(crate) const CLAIM: Opcode = opcode::none(MAGIC, 1);
/// `PCIE_DRIVER_SET_DEVLAYOUT`.
pub(crate) const SET_DEVLAYOUT: Opcode = opcode::write::<DevLayout>(MAGIC, 2);
/// `PCIE_DRIVER_SPI32_TRANSACT`.
pub(crate) const SPI32_TRANSACT: Opcode = opcode::read_write::<Spi32>(MAGIC, 4);
/// `PCIE_DRIVER_SI2C_TRANSACT`.
pub(crate) const SI2C_TRANSACT: Opcode = opcode::read_write::<Si2c>(MAGIC, 5);
/// `PCIE_DRIVER_DMA_CONF`.
pub(crate) const DMA_CONF: Opcode = opcode::read_write::<SdmaConf>(MAGIC, 16);
/// `PCIE_DRIVER_DMA_UNCONF`: the stream number is the argument itself.
pub(crate) const DMA_UNCONF: Opcode = opcode::write::<u32>(MAGIC, 16);
/// `PCIE_DRIVER_DMA_WAIT_OOB`: returns how many buffers are ready.
pub(crate) const DMA_WAIT_OOB: Opcode = opcode::read_write::<WaitOob>(MAGIC, 17);
/// `PCIE_DRIVER_DMA_ALLOC_OOB`: returns how many TX buffers are free.
pub(crate) const DMA_ALLOC_OOB: Opcode = opcode::read_write::<WaitOob>(MAGIC, 19);
/// `PCIE_DRIVER_CLAIM_VERSION`: the version is the argument itself.
pub(crate) const CLAIM_VERSION: Opcode = opcode::write::<u32>(MAGIC, 23);
/// `PCIE_DRIVER_DMA_RELEASE`: the stream number is the argument itself; the driver writes
/// its bits 31:8 to the stream's confirm register, so they must be zero.
pub(crate) const DMA_RELEASE: Opcode = opcode::write::<u32>(MAGIC, 24);

/// The interface version this transport speaks (`CLAIM_VERSION`'s argument).
pub(crate) const INTERFACE_VERSION: u32 = 3;

/// The XMASS device's ioctl group (`PCIE_XMASS_DRIVER_MAGIC`), on `/dev/xmassN`.
const XMASS_MAGIC: u8 = 0xdc;

/// The bytes the XMASS flash requests move through their buffer: the switch flash's first
/// 64 KiB. The header does not say; libusdr's `tools/xmass_fwupd.c` passes buffers of this
/// size (`BUFFER_SIZE`), and the driver's observed interface behaviour matches (see
/// PORTING.md's provenance note).
pub const XMASS_FLASH_BYTES: usize = 65_536;

/// The bytes `PCIE_GETIDS` writes: the switch's firmware ID (6), then the flash's (4).
/// `xmass_fwupd.c` passes `uint8_t[10]` and prints those two parts; the split is the
/// driver's observed behaviour, as for [`XMASS_FLASH_BYTES`].
pub const XMASS_IDS_BYTES: usize = 10;

// The XMASS requests' argument is a pointer to a buffer (`uint8_t*`) or an integer, and
// their codes encode that argument's size, not the buffer's, which is
// `XMASS_FLASH_BYTES` or `XMASS_IDS_BYTES`.

/// `PCIE_FLASH_READ`: reads [`XMASS_FLASH_BYTES`] of the switch flash into the buffer the
/// argument points at. Observed to return 1 on success.
pub(crate) const FLASH_READ: Opcode = opcode::read_write::<*mut u8>(XMASS_MAGIC, 1);
/// `PCIE_FLASH_ERASE`: erases the switch flash's first [`XMASS_FLASH_BYTES`]. The argument
/// is the integer `xmass_fwupd.c` passes, 0.
pub(crate) const FLASH_ERASE: Opcode = opcode::read_write::<u32>(XMASS_MAGIC, 2);
/// `PCIE_FLASH_WRITE`: programs [`XMASS_FLASH_BYTES`] from the buffer the argument points
/// at. Bytes `0xe00..0xf00` may read back changed (`xmass_fwupd.c` does not compare them).
pub(crate) const FLASH_WRITE: Opcode = opcode::read_write::<*mut u8>(XMASS_MAGIC, 3);
/// `PCIE_GETIDS`: writes [`XMASS_IDS_BYTES`] to the buffer the argument points at.
pub(crate) const GETIDS: Opcode = opcode::read_write::<*mut u8>(XMASS_MAGIC, 4);

// Layout checks against the C header, for 64-bit targets; the oracle repeats them against
// the header itself.
const _: () = {
    assert!(size_of::<Uuid>() == 16);
    assert!(size_of::<DevLayout>() == 596);
    assert!(core::mem::offset_of!(DevLayout, spi_base) == 32);
    assert!(core::mem::offset_of!(DevLayout, i2c_base) == 128);
    assert!(core::mem::offset_of!(DevLayout, idx_regsp_base) == 176);
    assert!(core::mem::offset_of!(DevLayout, stream_cfg_base) == 208);
    assert!(core::mem::offset_of!(DevLayout, intfifo_uaddr) == 528);
    assert!(core::mem::offset_of!(DevLayout, bucket_core) == 576);
    assert!(core::mem::offset_of!(DevLayout, poll_event_wr) == 592);
    assert!(size_of::<Spi32>() == 8);
    assert!(size_of::<Si2c>() == 48);
    assert!(core::mem::offset_of!(Si2c, rdb) == 20);
    assert!(core::mem::offset_of!(Si2c, wrb_p) == 32);
    assert!(size_of::<SdmaConf>() == 32);
    assert!(core::mem::offset_of!(SdmaConf, out_vma_off) == 16);
    assert!(size_of::<WaitOob>() == 16);
    assert!(core::mem::offset_of!(WaitOob, oobdata) == 8);
    // `_IOWR(0xDC, n, uint8_t*)` and `_IOWR(0xDC, 2, uint32_t)` on 64-bit Linux.
    assert!(FLASH_READ == 0xc008_dc01);
    assert!(FLASH_ERASE == 0xc004_dc02);
    assert!(FLASH_WRITE == 0xc008_dc03);
    assert!(GETIDS == 0xc008_dc04);
};
