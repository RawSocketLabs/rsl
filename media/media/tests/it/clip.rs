//! Clips to open, and ways to change them.

use std::fs;
use std::path::PathBuf;

use media::{Error, Source};
use tempfile::TempDir;

/// A clip in memory.
pub(crate) struct Clip(pub(crate) Vec<u8>);

impl Clip {
    /// Reads one of the clips.
    pub(crate) fn load(name: &str) -> Self {
        Self(fs::read(Self::path(name)).expect("clip"))
    }

    /// Where a clip is.
    pub(crate) fn path(name: &str) -> PathBuf {
        [env!("CARGO_MANIFEST_DIR"), "tests", "clips", name]
            .iter()
            .collect()
    }

    /// Opens it from a file whose name says nothing about what it is.
    pub(crate) fn open(&self) -> Result<Source, Error> {
        let folder = TempDir::new().expect("temporary folder");
        let path = folder.path().join("clip");
        fs::write(&path, &self.0).expect("written");
        media::open(path)
    }

    /// Replaces the only place that holds `old`, with as many bytes.
    pub(crate) fn patch(mut self, old: &[u8], new: &[u8]) -> Self {
        assert_eq!(old.len(), new.len());
        let mut places = (0..self.0.len()).filter(|&at| self.0[at..].starts_with(old));
        let at = places.next().expect("it is there");
        assert_eq!(places.next(), None, "{old:?} is there twice");
        self.0[at..][..new.len()].copy_from_slice(new);
        self
    }

    /// Replaces what the atom at the end of `path` holds. For each step it is the first atom of that name.
    /// Nothing may follow it that is found by its offset in the file.
    pub(crate) fn rewrite(mut self, path: &[&[u8; 4]], change: impl FnOnce(&mut Vec<u8>)) -> Self {
        let mut within = 0..self.0.len();
        let mut starts = Vec::new();
        for name in path {
            let mut at = within.start;
            while &self.0[at + 4..at + 8] != *name {
                at += self.size_at(at);
                assert!(at < within.end, "no {name:?}");
            }
            starts.push(at);
            within = at + 8..at + self.size_at(at);
        }
        let mut content = self.0[within.clone()].to_vec();
        change(&mut content);
        for at in starts {
            let size = self.size_at(at) - within.len() + content.len();
            let size = u32::try_from(size).expect("small");
            self.0[at..][..4].copy_from_slice(&size.to_be_bytes());
        }
        self.0.splice(within, content);
        self
    }

    /// Add a sample table box to a single-track test movie with stco.
    pub(crate) fn with_table_extra(&self, extra: &[u8]) -> Self {
        Clip(self.0.clone())
            .rewrite(
                &[b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stco"],
                |body| {
                    for offset in body[8..].as_chunks_mut::<4>().0 {
                        let next =
                            u32::from_be_bytes(*offset) + u32::try_from(extra.len()).unwrap();
                        *offset = next.to_be_bytes();
                    }
                },
            )
            .rewrite(&TABLES, |body| body.extend(extra))
    }

    /// Add a box to a single-run track fragment and keep trun pointing
    /// at the same sample in its mdat.
    pub(crate) fn with_fragment_extra(&self, extra: &[u8]) -> Self {
        Clip(self.0.clone())
            .rewrite(&[b"moof", b"traf", b"trun"], |body| {
                let old = u32::from_be_bytes(body[8..12].try_into().unwrap());
                let next = old + u32::try_from(extra.len()).unwrap();
                body[8..12].copy_from_slice(&next.to_be_bytes());
            })
            .rewrite(&[b"moof", b"traf"], |body| body.extend(extra))
    }

    fn size_at(&self, at: usize) -> usize {
        let size = self.0[at..][..4].try_into().expect("four bytes");
        u32::from_be_bytes(size) as usize
    }
}

/// Where the tables of a file's first track are.
pub(crate) const TABLES: [&[u8; 4]; 5] = [b"moov", b"trak", b"mdia", b"minf", b"stbl"];

/// Big-endian words, as MP4 stores them.
pub(crate) fn words(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|word| word.to_be_bytes()).collect()
}

/// An atom of an MP4 file, or a whole one of only these.
pub(crate) fn atom(name: [u8; 4], body: &[u8]) -> Vec<u8> {
    let size = u32::try_from(body.len() + 8).expect("small");
    [&size.to_be_bytes(), &name[..], body].concat()
}

/// An element of a Matroska file.
pub(crate) fn element(id: &[u8], body: &[u8]) -> Vec<u8> {
    let size = u32::try_from(body.len()).expect("small");
    // A size in eight bytes, which the first bit says.
    [id, &[1, 0, 0, 0], &size.to_be_bytes(), body].concat()
}

/// A Matroska file without frames, whose track entries hold these after their numbers.
pub(crate) fn matroska(entries: &[Vec<u8>]) -> Clip {
    matroska_with("matroska", entries, &[])
}

/// The same, of this type and with `rest` after the tracks.
pub(crate) fn matroska_with(doc_type: &str, entries: &[Vec<u8>], rest: &[u8]) -> Clip {
    matroska_about(doc_type, &[], entries, rest)
}

/// The same, with this in its Info.
pub(crate) fn matroska_about(
    doc_type: &str,
    info: &[u8],
    entries: &[Vec<u8>],
    rest: &[u8],
) -> Clip {
    let entries = (1..).zip(entries).flat_map(|(number, entry)| {
        let numbers = [
            element(&[0xD7], &[number]),
            element(&[0x73, 0xC5], &[number]),
        ];
        element(&[0xAE], &[&numbers.concat()[..], entry].concat())
    });
    let entries: Vec<_> = entries.collect();
    let header = element(
        &[0x1A, 0x45, 0xDF, 0xA3],
        &element(&[0x42, 0x82], doc_type.as_bytes()),
    );
    let info = element(&[0x15, 0x49, 0xA9, 0x66], info);
    let tracks = element(&[0x16, 0x54, 0xAE, 0x6B], &entries);
    let segment = element(&[0x18, 0x53, 0x80, 0x67], &[&info, &tracks, rest].concat());
    Clip([header, segment].concat())
}

/// What an entry of [`matroska`] needs: the number of its kind and the name of its codec.
pub(crate) fn entry(kind: u8, codec: &str) -> Vec<u8> {
    [
        element(&[0x83], &[kind]),
        element(&[0x86], codec.as_bytes()),
    ]
    .concat()
}
