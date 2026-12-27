use super::*;

/// Why a simulated generation change stopped.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Failure {
    /// An injected interruption before a write.
    Crash,

    /// A violation of the generation protocol.
    Protocol(Fault),
}

impl From<Fault> for Failure {
    fn from(fault: Fault) -> Self {
        Self::Protocol(fault)
    }
}

/// In-memory selector and two target tables for crash tests.
#[derive(Default)]
struct Memory {
    /// The active selector, version words and proofs.
    words: [u64; 5],

    /// Two installed target identities for each slot.
    targets: [[u64; 2]; 2],

    /// Successful steps remaining before an injected failure, or no limit.
    steps: Option<usize>,
}

impl Memory {
    fn checkpoint(&mut self) -> Result<(), Failure> {
        if let Some(n) = self.steps {
            self.steps = Some(n.checked_sub(1).ok_or(Failure::Crash)?);
        }
        Ok(())
    }
}

impl Control for Memory {
    type Error = Failure;

    fn read(&self, index: u32) -> Result<u64, Failure> {
        Ok(self.words[index as usize])
    }

    fn write(&mut self, index: u32, value: u64) -> Result<(), Failure> {
        self.checkpoint()?;
        self.words[index as usize] = value;
        Ok(())
    }

    fn fingerprint(&self, slot: Slot) -> Result<u64, Failure> {
        let [a, b] = self.targets[slot.index() as usize];
        Ok(a * 100 + b)
    }
}

fn fixture() -> Memory {
    let mut m = Memory {
        targets: [[1, 2], [3, 4]],
        ..Default::default()
    };
    initialize(&mut m, 11).unwrap();
    stage(&mut m, 22, |_, _| Ok(())).unwrap();
    assert_eq!(m.words, [0, 11, 22, 102, 304]);
    m
}

#[test]
fn interrupt_every_write_including_each_target_then_resume_or_rollback() {
    for stop in 0..=6 {
        let mut m = fixture();
        m.steps = Some(stop);
        let install = |m: &mut Memory, slot: Slot| {
            assert_eq!(slot, Slot::Second);
            assert_eq!(m.words[2], 0);
            for index in 0..2 {
                m.checkpoint()?;
                m.targets[1][index] = 5 + index as u64;
            }
            Ok(())
        };
        let result = stage(&mut m, 33, install).and_then(|_| activate(&mut m, 33));
        m.steps = None;
        if stop < 6 {
            assert_eq!(result, Err(Failure::Crash));
            assert_eq!(current(&m), Ok(11));
            assert_eq!(m.targets[0], [1, 2]);
            if stop < 5 {
                assert_eq!(activate(&mut m, 33), Err(Fault::Unsealed.into()));
            }
            if stop > 0 {
                assert_eq!(activate(&mut m, 22), Err(Fault::Unsealed.into()));
            }
            assert_eq!(stage(&mut m, 33, install), Ok(stop < 5));
            activate(&mut m, 33).unwrap();
        } else {
            result.unwrap();
        }
        assert_eq!(current(&m), Ok(33));
        assert_eq!(m.words, [1, 11, 33, 102, 506]);
        activate(&mut m, 11).unwrap();
        assert_eq!(current(&m), Ok(11));
    }
}

#[test]
fn cached_candidate_must_still_have_its_proof() {
    let mut m = fixture();
    assert!(!stage(&mut m, 22, |_, _| panic!("already installed")).unwrap());
    m.targets = [[1, 2], [7, 4]];
    assert_eq!(activate(&mut m, 22), Err(Fault::Changed.into()));
    assert_eq!(current(&m), Ok(11));
    assert!(
        stage(&mut m, 22, |m, _| {
            m.targets = [[1, 2], [3, 4]];
            Ok(())
        })
        .unwrap()
    );
    activate(&mut m, 22).unwrap();
    m.targets = [[1, 2], [7, 4]];
    assert_eq!(current(&m), Err(Fault::Changed.into()));
}

#[test]
fn invalid_requests_do_not_mutate_the_table() {
    let mut m = fixture();
    let initial = m.words;
    assert_eq!(initialize(&mut m, 11), Err(Fault::Initialized.into()));
    assert_eq!(stage(&mut m, 0, |_, _| panic!()), Err(Fault::ZeroId.into()));
    assert_eq!(activate(&mut m, 0), Err(Fault::ZeroId.into()));
    assert_eq!(activate(&mut m, 11), Err(Fault::Unsealed.into()));
    assert_eq!(initial, m.words);
    m.words = [2, 11, 22, 102, 304];
    assert_eq!(current(&m), Err(Fault::Selector.into()));
    assert_eq!(
        stage(&mut m, 33, |_, _| panic!()),
        Err(Fault::Selector.into())
    );
    assert_eq!(activate(&mut m, 22), Err(Fault::Selector.into()));
}
