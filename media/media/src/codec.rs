//! Codecs by one name each, whatever a container calls them.

use std::fmt;

use media_isobmff::Entry;

/// Lists the codecs with the name to show for each.
macro_rules! codecs {
    ($($(#[$doc:meta])* $codec:ident = $name:literal;)*) => {
        /// What decodes a track.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        #[non_exhaustive]
        pub enum Codec {
            $($(#[$doc])* $codec,)*
        }

        impl fmt::Display for Codec {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.pad(match self {
                    $(Self::$codec => $name,)*
                })
            }
        }
    };
}

codecs! {
    /// H.264, also called AVC.
    H264 = "H.264";

    /// H.265, also called HEVC. Dolby Vision that builds on it is included.
    H265 = "H.265";

    /// H.266, also called VVC.
    H266 = "H.266";

    /// AV1.
    Av1 = "AV1";

    /// VP8.
    Vp8 = "VP8";

    /// VP9.
    Vp9 = "VP9";

    /// MPEG-1 video.
    Mpeg1 = "MPEG-1 video";

    /// MPEG-2 video.
    Mpeg2 = "MPEG-2 video";

    /// MPEG-4 Visual, known from `DivX` and `Xvid`.
    Mpeg4 = "MPEG-4 Visual";

    /// H.263.
    H263 = "H.263";

    /// Motion JPEG: every picture is a JPEG.
    Mjpeg = "Motion JPEG";

    /// JPEG, of an image on its own.
    Jpeg = "JPEG";

    /// PNG.
    Png = "PNG";

    /// Apple `ProRes`.
    ProRes = "ProRes";

    /// Theora.
    Theora = "Theora";

    /// FFV1.
    Ffv1 = "FFV1";

    /// Pictures that are not compressed.
    RawVideo = "uncompressed";

    /// AAC of any profile.
    Aac = "AAC";

    /// MPEG audio layer III.
    Mp3 = "MP3";

    /// MPEG audio layer II.
    Mp2 = "MP2";

    /// MPEG audio layer I.
    Mp1 = "MP1";

    /// MPEG audio of which the file does not say the layer. In an MP4 file it is nearly always MP3, and in a WAV file
    /// MP2, as that has a number of its own for MP3.
    MpegAudio = "MPEG audio";

    /// Opus.
    Opus = "Opus";

    /// Vorbis.
    Vorbis = "Vorbis";

    /// Speex, a speech codec that Opus replaced.
    Speex = "Speex";

    /// FLAC.
    Flac = "FLAC";

    /// Apple Lossless.
    Alac = "ALAC";

    /// AC-3, also called Dolby Digital.
    Ac3 = "AC-3";

    /// E-AC-3, also called Dolby Digital Plus.
    Eac3 = "E-AC-3";

    /// AC-4.
    Ac4 = "AC-4";

    /// Dolby `TrueHD`.
    TrueHd = "TrueHD";

    /// DTS of any kind.
    Dts = "DTS";

    /// AMR, the narrowband speech codec of old phones.
    AmrNb = "AMR";

    /// AMR-WB, its wideband successor.
    AmrWb = "AMR-WB";

    /// Sound that is not compressed. [`Setup::stored_name`](crate::Setup::stored_name) says how its
    /// values are stored.
    Pcm = "PCM";

    /// Sound in 8 bits a value by G.711's µ-law.
    MuLaw = "µ-law";

    /// Sound in 8 bits a value by G.711's A-law.
    ALaw = "A-law";

    /// Plain text with times, also called SRT.
    SubRip = "SubRip";

    /// `WebVTT`.
    WebVtt = "WebVTT";

    /// Styled text of `SubStation` Alpha, either version.
    Ass = "ASS";

    /// The text format of 3GPP, which MP4 files use.
    TimedText = "3GPP text";

    /// Text of `QuickTime`, used for subtitles and chapter names.
    QuickTimeText = "QuickTime text";

    /// TTML, text as XML.
    Ttml = "TTML";

    /// Subtitles as pictures, from Blu-ray discs.
    Pgs = "PGS";

    /// Subtitles as pictures, from DVDs.
    VobSub = "VobSub";

    /// Subtitles as pictures, from digital television.
    DvbSub = "DVB subtitles";

    /// CEA-608 or CEA-708 captions.
    Captions = "CEA captions";

    /// Another, or one that the file does not name.
    /// [`Setup::stored_name`](crate::Setup::stored_name) has what it says.
    Other = "other";
}

impl Codec {
    /// The codec of an MP4 sample entry, looked for inside encryption.
    pub(crate) fn of_entry(entry: &Entry) -> Self {
        let code = entry.original.unwrap_or(entry.codec);
        match &code.0 {
            b"avc1" | b"avc2" | b"avc3" | b"avc4" => Self::H264,
            b"hvc1" | b"hev1" | b"dvh1" | b"dvhe" => Self::H265,
            b"vvc1" | b"vvi1" => Self::H266,
            b"av01" | b"dav1" => Self::Av1,
            b"vp08" => Self::Vp8,
            b"vp09" => Self::Vp9,
            b"mp4v" | b"mp4a" => entry.object_type().map_or(Self::Other, Self::of_object),
            b"s263" | b"h263" | b"H263" => Self::H263,
            b"jpeg" | b"mjpa" | b"mjpb" => Self::Mjpeg,
            b"apch" | b"apcn" | b"apcs" | b"apco" | b"ap4h" | b"ap4x" => Self::ProRes,
            b"raw " if entry.video.is_some() => Self::RawVideo,
            b".mp3" => Self::Mp3,
            b"Opus" => Self::Opus,
            b"fLaC" => Self::Flac,
            b"alac" => Self::Alac,
            b"ac-3" => Self::Ac3,
            b"ec-3" => Self::Eac3,
            b"ac-4" => Self::Ac4,
            b"mlpa" => Self::TrueHd,
            b"dtsc" | b"dtse" | b"dtsh" | b"dtsl" | b"dtsx" => Self::Dts,
            b"samr" => Self::AmrNb,
            b"sawb" => Self::AmrWb,
            b"ulaw" => Self::MuLaw,
            b"alaw" => Self::ALaw,
            b"raw " | b"twos" | b"sowt" | b"NONE" | b"lpcm" | b"ipcm" | b"fpcm" | b"in24"
            | b"in32" | b"fl32" | b"fl64" => Self::Pcm,
            b"tx3g" => Self::TimedText,
            b"text" => Self::QuickTimeText,
            b"wvtt" => Self::WebVtt,
            b"stpp" => Self::Ttml,
            b"c608" | b"c708" => Self::Captions,
            _ => Self::Other,
        }
    }

    /// The codec behind a number that `esds` holds.
    const fn of_object(object_type: u8) -> Self {
        match object_type {
            0x20 => Self::Mpeg4,
            0x21 => Self::H264,
            0x23 => Self::H265,
            0x60..=0x65 => Self::Mpeg2,
            0x6A => Self::Mpeg1,
            0x6C => Self::Mjpeg,
            0xB1 => Self::Vp9,
            0x40 | 0x66..=0x68 => Self::Aac,
            0x69 | 0x6B => Self::MpegAudio,
            0xA5 => Self::Ac3,
            0xA6 => Self::Eac3,
            0xA9..=0xAC => Self::Dts,
            0xAD => Self::Opus,
            // Not registered, but ffmpeg writes and reads it.
            0xDD => Self::Vorbis,
            _ => Self::Other,
        }
    }

    /// The codec that WAV files have this number for.
    pub(crate) const fn of_wav(number: u16) -> Self {
        match number {
            0x0001 | 0x0003 => Self::Pcm,
            0x0006 => Self::ALaw,
            0x0007 => Self::MuLaw,
            // It stands for layer I as well.
            0x0050 => Self::MpegAudio,
            0x0055 => Self::Mp3,
            0x00FF | 0x1600 | 0x1610 => Self::Aac,
            0x2000 => Self::Ac3,
            0x2001 => Self::Dts,
            0x566F => Self::Vorbis,
            0x704F => Self::Opus,
            0xF1AC => Self::Flac,
            _ => Self::Other,
        }
    }

    /// The codec that Matroska calls `id`.
    pub(crate) fn of_matroska(id: &str) -> Self {
        match id {
            "V_MPEG4/ISO/AVC" => Self::H264,
            "V_MPEGH/ISO/HEVC" => Self::H265,
            "V_MPEGI/ISO/VVC" => Self::H266,
            "V_AV1" => Self::Av1,
            "V_VP8" => Self::Vp8,
            "V_VP9" => Self::Vp9,
            "V_MPEG1" => Self::Mpeg1,
            "V_MPEG2" => Self::Mpeg2,
            "V_MPEG4/ISO/SP" | "V_MPEG4/ISO/ASP" | "V_MPEG4/ISO/AP" => Self::Mpeg4,
            "V_MJPEG" => Self::Mjpeg,
            "V_PRORES" => Self::ProRes,
            "V_THEORA" => Self::Theora,
            "V_FFV1" => Self::Ffv1,
            "V_UNCOMPRESSED" => Self::RawVideo,
            "A_MPEG/L3" => Self::Mp3,
            "A_MPEG/L2" => Self::Mp2,
            "A_MPEG/L1" => Self::Mp1,
            "A_OPUS" => Self::Opus,
            "A_VORBIS" => Self::Vorbis,
            "A_FLAC" => Self::Flac,
            "A_ALAC" => Self::Alac,
            "A_EAC3" => Self::Eac3,
            "A_TRUEHD" => Self::TrueHd,
            "A_PCM/INT/LIT" | "A_PCM/INT/BIG" | "A_PCM/FLOAT/IEEE" => Self::Pcm,
            "S_TEXT/UTF8" | "S_TEXT/ASCII" => Self::SubRip,
            "S_TEXT/WEBVTT" => Self::WebVtt,
            "S_TEXT/ASS" | "S_TEXT/SSA" | "S_ASS" | "S_SSA" => Self::Ass,
            "S_HDMV/PGS" => Self::Pgs,
            "S_VOBSUB" => Self::VobSub,
            "S_DVBSUB" => Self::DvbSub,
            // Older files have a name for each use of WebVTT, and add the profile of AAC and the like.
            _ if id.starts_with("D_WEBVTT/") => Self::WebVtt,
            _ if id == "A_AAC" || id.starts_with("A_AAC/") => Self::Aac,
            _ if id == "A_AC3" || id.starts_with("A_AC3/") => Self::Ac3,
            _ if id == "A_DTS" || id.starts_with("A_DTS/") => Self::Dts,
            _ => Self::Other,
        }
    }
}
