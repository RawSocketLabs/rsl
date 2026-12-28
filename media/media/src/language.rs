//! The language of a track, which each container names in its own way.

use media_isobmff::Language as Mp4Language;
use media_matroska::Language;

/// Languages that ISO 639-2 has two codes for: the one that MP4 uses, which is made from what the language calls
/// itself, and the one from its English name, which Matroska uses.
const ENGLISH: [(&str, &str); 20] = [
    ("bod", "tib"),
    ("ces", "cze"),
    ("cym", "wel"),
    ("deu", "ger"),
    ("ell", "gre"),
    ("eus", "baq"),
    ("fas", "per"),
    ("fra", "fre"),
    ("hye", "arm"),
    ("isl", "ice"),
    ("kat", "geo"),
    ("mkd", "mac"),
    ("mri", "mao"),
    ("msa", "may"),
    ("mya", "bur"),
    ("nld", "dut"),
    ("ron", "rum"),
    ("slk", "slo"),
    ("sqi", "alb"),
    ("zho", "chi"),
];

/// What Matroska calls the language of an MP4 track. `None` if it is a number that is not known here, or has
/// characters that no language has.
pub(crate) fn to_matroska(stored: &Mp4Language) -> Option<Language> {
    let code = match stored {
        Mp4Language::Bcp47(tag) => return is_tag(tag).then(|| Language::Bcp47(tag.clone())),
        Mp4Language::Iso639(code) => {
            let known = ENGLISH.iter().find(|(own, _)| own == code);
            known.map_or(&code[..], |&(_, english)| english)
        }
        Mp4Language::Macintosh(0) => "eng",
        Mp4Language::Macintosh(_) => return None,
        Mp4Language::Unspecified => "und",
    };
    let is_plain = code.bytes().all(|byte| byte.is_ascii_graphic());
    is_plain.then(|| Language::Matroska(code.into()))
}

/// What MP4 calls the language of a Matroska track. `None` if it has no such code.
pub(crate) fn to_mp4(stored: &Language) -> Option<Mp4Language> {
    let code = match stored {
        Language::Bcp47(tag) => return is_tag(tag).then(|| Mp4Language::Bcp47(tag.clone())),
        // RFC 9559 section 5.1.4.1.19: that is what a file means that does not say.
        Language::Undeclared => "eng",
        // A country can follow, as in `fre-ca`.
        Language::Matroska(code) => code.split('-').next().unwrap_or_default(),
    };
    let known = ENGLISH.iter().find(|&&(_, english)| english == code);
    let code = known.map_or(code, |&(own, _)| own);
    let is_code = code.len() == 3 && code.bytes().all(|byte| byte.is_ascii_lowercase());
    is_code.then(|| Mp4Language::Iso639(code.into()))
}

fn is_tag(tag: &str) -> bool {
    !tag.is_empty() && tag.bytes().all(|byte| byte.is_ascii_graphic())
}
