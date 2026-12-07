use std::fmt;

use crate::ffi::{DSDStationType, DSDSyncType};

#[cxx::bridge()]
pub mod ffi {
    /// Station role reported for the current signal.
    #[repr(u32)]
    #[derive(Debug)]
    pub enum DSDStationType {
        /// The current signal has no applicable station role.
        DSDStationTypeNotApplicable,

        /// Transmission identified as coming from a base station.
        DSDBaseStation,

        /// Transmission identified as coming from a mobile station.
        DSDMobileStation,
    }

    /// Frame decoder selection passed to DSDcc.
    #[repr(u32)]
    pub enum DSDDecodeMode {
        /// Select the frame formats supported at the current symbol rate.
        DSDDecodeAuto,

        /// Clear the enabled frame decoders when this mode is selected.
        DSDDecodeNone,

        /// Decode APCO Project 25 Phase 1 frames.
        DSDDecodeP25P1,

        /// Decode D-STAR frames.
        DSDDecodeDStar,

        /// Decode the 4.8 kbit/s NXDN format.
        DSDDecodeNXDN48,

        /// Decode the 9.6 kbit/s NXDN format.
        DSDDecodeNXDN96,

        /// Decode ProVoice frames.
        DSDDecodeProVoice,

        /// Decode Digital Mobile Radio frames.
        DSDDecodeDMR,

        /// Decode X2-TDMA frames.
        DSDDecodeX2TDMA,

        /// Decode digital Private Mobile Radio frames.
        DSDDecodeDPMR,

        /// Decode Yaesu System Fusion frames.
        DSDDecodeYSF,
    }

    /// Frame synchronization pattern reported by DSDcc.
    #[repr(u32)]
    #[derive(Debug)]
    pub enum DSDSyncType {
        /// Positive-polarity P25 Phase 1 sync.
        DSDSyncP25p1P,

        /// Inverted P25 Phase 1 sync.
        DSDSyncP25p1N,

        /// Positive-polarity X2-TDMA data sync.
        DSDSyncX2TDMADataP,

        /// Inverted X2-TDMA voice sync.
        DSDSyncX2TDMAVoiceN,

        /// Positive-polarity X2-TDMA voice sync.
        DSDSyncX2TDMAVoiceP,

        /// Inverted X2-TDMA data sync.
        DSDSyncX2TDMADataN,

        /// Positive-polarity D-STAR sync.
        DSDSyncDStarP,

        /// Inverted D-STAR sync.
        DSDSyncDStarN,

        /// Positive-polarity NXDN sync.
        DSDSyncNXDNP,

        /// Inverted NXDN sync.
        DSDSyncNXDNN,

        /// Base-station DMR data burst.
        DSDSyncDMRDataP,

        /// Mobile-station DMR data burst.
        DSDSyncDMRDataMS,

        /// Base-station DMR voice burst.
        DSDSyncDMRVoiceP,

        /// Mobile-station DMR voice burst.
        DSDSyncDMRVoiceMS,

        /// Positive-polarity ProVoice sync.
        DSDSyncProVoiceP,

        /// Inverted ProVoice sync.
        DSDSyncProVoiceN,

        /// Positive-polarity NXDN data sync.
        DSDSyncNXDNDataP,

        /// Inverted NXDN data sync.
        DSDSyncNXDNDataN,

        /// Positive-polarity D-STAR header sync.
        DSDSyncDStarHeaderP,

        /// Inverted D-STAR header sync.
        DSDSyncDStarHeaderN,

        /// dPMR frame sync.
        DSDSyncDPMR,

        /// dPMR packet sync.
        DSDSyncDPMRPacket,

        /// dPMR payload sync.
        DSDSyncDPMRPayload,

        /// dPMR end-of-transmission sync.
        DSDSyncDPMREnd,

        /// Yaesu System Fusion frame sync.
        DSDSyncYSF,

        /// No frame sync identified.
        DSDSyncNone,
    }

    unsafe extern "C++" {
        include!("rust_dsdcc.h");

        type DSDDecoder;
        type DSDDecodeMode;
        type DSDSyncType;
        type DSDStationType;

        fn run(self: &DSDDecoder, sample: i16);
        fn setQuiet(self: &DSDDecoder);
        fn setDecodeMode(self: &DSDDecoder, mode: DSDDecodeMode, on: bool);
        fn getSlot0Text(self: &DSDDecoder) -> String;
        fn getSlot1Text(self: &DSDDecoder) -> String;
        fn getSyncType(self: &DSDDecoder) -> DSDSyncType;
        fn getFrameTypeText(self: &DSDDecoder) -> String;
        fn getFrameSubtypeText(self: &DSDDecoder) -> String;
        fn getStationType(self: &DSDDecoder) -> DSDStationType;

        fn create_dsddecoder() -> UniquePtr<DSDDecoder>;
    }
}

/// Stateful digital-speech decoder fed one signed sample at a time.
pub struct DSDDecoder {
    /// Owns the native decoder and its accumulated state.
    internal: cxx::UniquePtr<ffi::DSDDecoder>,
}

impl DSDDecoder {
    pub fn new() -> Self {
        DSDDecoder {
            internal: ffi::create_dsddecoder(),
        }
    }

    pub fn run(&self, sample: i16) {
        self.internal.run(sample);
    }

    pub fn set_quiet(&self) {
        self.internal.setQuiet();
    }

    pub fn set_decode_mode(&self, mode: ffi::DSDDecodeMode, on: bool) {
        self.internal.setDecodeMode(mode, on);
    }

    pub fn get_slot_0_text(&self) -> String {
        self.internal.getSlot0Text()
    }

    pub fn get_slot_1_text(&self) -> String {
        self.internal.getSlot1Text()
    }

    pub fn get_sync_type(&self) -> ffi::DSDSyncType {
        self.internal.getSyncType()
    }

    pub fn get_frame_type_text(&self) -> String {
        self.internal.getFrameTypeText()
    }

    pub fn get_frame_subtype_text(&self) -> String {
        self.internal.getFrameSubtypeText()
    }

    pub fn get_station_type(&self) -> ffi::DSDStationType {
        self.internal.getStationType()
    }
}

impl fmt::Display for DSDSyncType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self)
    }
}

impl fmt::Display for DSDStationType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self)
    }
}
