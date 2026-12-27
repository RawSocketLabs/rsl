//! Codecs by the names that containers have for them.

use media::{Codec, Kind, Source};

use crate::clip::{Clip, TABLES, atom, entry, matroska, words};

/// The codec of a file with one track in it, or of its first.
fn codec(clip: &Clip) -> Codec {
    let source = clip.open().expect("it opens");
    source.tracks()[0].setups[0].codec
}

/// `talk.mp4` with another sample entry for its pictures.
fn with_entry(name: [u8; 4], atoms: &[u8]) -> Clip {
    let path = [&TABLES[..], &[b"stsd"]].concat();
    Clip::load("talk.mp4").rewrite(&path, |table| {
        let mut body = [0; 78];
        body[7] = 1;
        *table = words(&[0, 1]);
        table.extend(atom(name, &[&body, atoms].concat()));
    })
}

#[test]
fn names_of_pictures_in_mp4() {
    for (name, expected) in [
        (b"avc3", Codec::H264),
        (b"hvc1", Codec::H265),
        (b"hev1", Codec::H265),
        (b"dvh1", Codec::H265),
        (b"vvc1", Codec::H266),
        (b"av01", Codec::Av1),
        (b"vp08", Codec::Vp8),
        (b"vp09", Codec::Vp9),
        (b"s263", Codec::H263),
        (b"jpeg", Codec::Mjpeg),
        (b"apch", Codec::ProRes),
        (b"raw ", Codec::RawVideo),
        (b"mp4v", Codec::Other),
        (b"what", Codec::Other),
    ] {
        assert_eq!(
            codec(&with_entry(*name, &[])),
            expected,
            "{}",
            name.escape_ascii()
        );
    }
}

/// `mp4a` and `mp4v` stand for whatever this number says.
#[test]
fn numbers_in_esds() {
    for (number, expected) in [
        (0x20, Codec::Mpeg4),
        (0x40, Codec::Aac),
        (0x61, Codec::Mpeg2),
        (0x67, Codec::Aac),
        (0x69, Codec::MpegAudio),
        (0x6A, Codec::Mpeg1),
        (0x6B, Codec::MpegAudio),
        (0x6C, Codec::Mjpeg),
        (0xA5, Codec::Ac3),
        (0xA6, Codec::Eac3),
        (0xA9, Codec::Dts),
        (0xAB, Codec::Dts),
        (0xAD, Codec::Opus),
        (0xDD, Codec::Vorbis),
        (0xFE, Codec::Other),
    ] {
        // A descriptor of 16 bytes, and in it one of 13 with the number first.
        let descriptors = [&[0, 0, 0, 0, 3, 18, 0, 1, 0, 4, 13, number][..], &[0; 12]].concat();
        let clip = with_entry(*b"mp4v", &atom(*b"esds", &descriptors));
        assert_eq!(codec(&clip), expected, "{number:#x}");
    }
}

#[test]
fn names_in_matroska() {
    let (video, audio, subtitle) = (1, 2, 17);
    for (kind, name, expected) in [
        (video, "V_MPEGH/ISO/HEVC", Codec::H265),
        (video, "V_AV1", Codec::Av1),
        (video, "V_VP8", Codec::Vp8),
        (video, "V_VP9", Codec::Vp9),
        (video, "V_MPEG4/ISO/ASP", Codec::Mpeg4),
        (video, "V_FFV1", Codec::Ffv1),
        (audio, "A_AAC/MPEG4/LC", Codec::Aac),
        (audio, "A_MPEG/L3", Codec::Mp3),
        (audio, "A_OPUS", Codec::Opus),
        (audio, "A_FLAC", Codec::Flac),
        (audio, "A_AC3/BSID9", Codec::Ac3),
        (audio, "A_EAC3", Codec::Eac3),
        (audio, "A_DTS/LOSSLESS", Codec::Dts),
        (audio, "A_PCM/INT/LIT", Codec::Pcm),
        (audio, "A_AACX", Codec::Other),
        (subtitle, "S_TEXT/UTF8", Codec::SubRip),
        (subtitle, "S_TEXT/WEBVTT", Codec::WebVtt),
        (subtitle, "D_WEBVTT/SUBTITLES", Codec::WebVtt),
        (subtitle, "D_WEBVTT/CAPTIONS", Codec::WebVtt),
        (subtitle, "S_TEXT/ASS", Codec::Ass),
        (subtitle, "S_HDMV/PGS", Codec::Pgs),
    ] {
        assert_eq!(codec(&matroska(&[entry(kind, name)])), expected, "{name}");
    }
}

#[test]
fn kinds_of_tracks_in_mp4() {
    for (handler, expected) in [
        (b"vide", Kind::Video),
        (b"sbtl", Kind::Subtitle),
        (b"subt", Kind::Subtitle),
        (b"subp", Kind::Subtitle),
        (b"text", Kind::Subtitle),
        (b"clcp", Kind::Subtitle),
        (b"tmcd", Kind::Other),
    ] {
        let clip = Clip::load("talk.mp4").patch(b"vide", handler);
        let source: Source = clip.open().expect("it opens");
        assert_eq!(
            source.tracks()[0].kind,
            expected,
            "{}",
            handler.escape_ascii()
        );
    }
}

/// The usual place for the bits has 16 here.
#[test]
fn bits_of_uncompressed_sound() {
    let tone = Clip::load("tone.pcm.mp4").open().expect("it opens");
    let setup = &tone.tracks()[0].setups[0];
    let bits = setup.sound.expect("sound").bits;
    assert_eq!(
        (setup.codec, &setup.stored_name[..], bits),
        (Codec::Pcm, "ipcm", Some(24))
    );
    let text = tone.to_string();
    assert!(
        text.contains("PCM  48000 Hz, 1 channel, 24 bits  0:00.010"),
        "{text}"
    );
}
