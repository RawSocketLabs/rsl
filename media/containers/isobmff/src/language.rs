//! The three letters that `mdhd` has for a language, worked out from a BCP 47 tag.

use crate::Language;

/// Languages with two letters in ISO 639-1, each followed by the three that ISO 639-2 has for it. Where that has
/// two codes, this is the one made from what the language calls itself, which MP4 uses.
const CODES: &str = "\
    aaaar ababk aeave afafr akaka amamh anarg arara asasm avava ayaym azaze babak bebel bgbul \
    bibis bmbam bnben bobod brbre bsbos cacat ceche chcha cocos crcre csces cuchu cvchv cycym \
    dadan dedeu dvdiv dzdzo eeewe elell eneng eoepo esspa etest eueus fafas ffful fifin fjfij \
    fofao frfra fyfry gagle gdgla glglg gngrn guguj gvglv hahau heheb hihin hohmo hrhrv hthat \
    huhun hyhye hzher iaina idind ieile igibo iiiii ikipk ioido isisl itita iuiku jajpn jvjav \
    kakat kgkon kikik kjkua kkkaz klkal kmkhm knkan kokor krkau kskas kukur kvkom kwcor kykir \
    lalat lbltz lglug lilim lnlin lolao ltlit lulub lvlav mgmlg mhmah mimri mkmkd mlmal mnmon \
    mrmar msmsa mtmlt mymya nanau nbnob ndnde nenep ngndo nlnld nnnno nonor nrnbl nvnav nynya \
    ococi ojoji omorm orori ososs papan pipli plpol pspus ptpor quque rmroh rnrun roron rurus \
    rwkin sasan scsrd sdsnd sesme sgsag sisin skslk slslv smsmo snsna sosom sqsqi srsrp ssssw \
    stsot susun svswe swswa tatam tetel tgtgk ththa titir tktuk tltgl tntsn toton trtur tstso \
    tttat twtwi tytah uguig ukukr ururd uzuzb veven vivie vovol wawln wowol xhxho yiyid yoyor \
    zazha zhzho zuzul";

impl Language {
    /// The code of the language that a BCP 47 tag starts with. `None` if ISO 639-2 has none. What follows, such
    /// as a country, has no place in it.
    pub(crate) fn code_of(tag: &str) -> Option<[u8; 3]> {
        let language = tag.split('-').next()?.to_ascii_lowercase();
        let known = || {
            CODES
                .split(' ')
                .find_map(|both| both.strip_prefix(&language[..]))
        };
        let code = match language.len() {
            2 => known()?,
            3 => &language,
            _ => return None,
        };
        let is_code = code.bytes().all(|letter| letter.is_ascii_lowercase());
        code.as_bytes().try_into().ok().filter(|_| is_code)
    }
}
