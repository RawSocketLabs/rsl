//! Inter prediction choices and their neighbor contexts (sections 6.4.17 and 9.3.2).
//! Reference numbers here are LAST, GOLDEN and ALTREF, not picture slot numbers.

use crate::adapt::Observed;
use crate::block::Cell;
use crate::boolean::Boolean;
use crate::probabilities::Probabilities;
use crate::{Error, Inter, ReferenceMode};

const LAST: u8 = 1;
const GOLDEN: u8 = 2;
const ALT: u8 = 3;

/// The four possible kinds of neighbor. The order lets symmetric contexts share one case.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Neighbor {
    /// Beyond the frame or tile column.
    Missing,

    /// No motion compensation.
    Intra,

    /// One reference.
    Single(u8),

    /// Two references, in prediction order.
    Pair([u8; 2]),
}

use Neighbor::{Intra, Missing, Pair, Single};

impl From<Option<Cell>> for Neighbor {
    fn from(cell: Option<Cell>) -> Self {
        match cell.map(|c| c.refs) {
            None => Missing,
            Some([0, _]) => Intra,
            Some([r, 0]) => Single(r),
            Some(both) => Pair(both),
        }
    }
}

/// The blocks above and to the left, ordered by prediction kind.
#[derive(Clone, Copy)]
pub(super) struct Neighbors([Neighbor; 2]);

/// The fixed reference and the two alternatives for compound prediction.
struct Compound {
    /// The only reference with this direction.
    fixed: u8,

    /// The two in the opposite direction.
    choices: [u8; 2],

    /// Which position in a pair holds the variable reference.
    index: usize,
}

impl From<Inter> for Compound {
    fn from(inter: Inter) -> Self {
        let [last, golden, alternate] = inter.references.map(|r| r.is_forward);
        let (fixed, choices) = if last == golden {
            (ALT, [LAST, GOLDEN])
        } else if last == alternate {
            (GOLDEN, [LAST, ALT])
        } else {
            (LAST, [GOLDEN, ALT])
        };
        let index = usize::from(!inter.references[usize::from(fixed - 1)].is_forward);
        Self {
            fixed,
            choices,
            index,
        }
    }
}

impl Neighbors {
    pub(super) fn new(above: Option<Cell>, left: Option<Cell>) -> Self {
        let a = Neighbor::from(above);
        let l = Neighbor::from(left);
        Self(if a > l { [l, a] } else { [a, l] })
    }

    pub(super) fn is_inter(self) -> usize {
        match self.0 {
            [Intra, Intra] => 3,
            [Missing, Intra] => 2,
            [Intra, _] => 1,
            _ => 0,
        }
    }

    pub(super) fn read(
        self,
        b: &mut Boolean<'_>,
        inter: Inter,
        mode: ReferenceMode,
        probabilities: &Probabilities,
        counts: &mut Observed,
    ) -> Result<[u8; 2], Error> {
        let pair = Compound::from(inter);
        let compound = match mode {
            ReferenceMode::Single => false,
            ReferenceMode::Compound => true,
            ReferenceMode::Select => {
                let ctx = self.compound(pair.fixed);
                counts.compound[ctx].read(b, probabilities.compound[ctx])?
            }
        };
        if compound {
            let ctx = self.variable(&pair);
            let second =
                counts.compound_reference[ctx].read(b, probabilities.compound_reference[ctx])?;
            let mut refs = [pair.fixed; 2];
            refs[pair.index] = pair.choices[usize::from(second)];
            return Ok(refs);
        }
        let first = self.last();
        let r = if counts.single_reference[first][0]
            .read(b, probabilities.single_reference[first][0])?
        {
            let second = self.golden();
            if counts.single_reference[second][1]
                .read(b, probabilities.single_reference[second][1])?
            {
                ALT
            } else {
                GOLDEN
            }
        } else {
            LAST
        };
        Ok([r, 0])
    }

    /// Whether both references will be used.
    fn compound(self, fixed: u8) -> usize {
        match self.0 {
            [Missing, Missing] => 1,
            [Missing | Intra, Intra] => 0,
            [Missing | Intra, Single(r)] => usize::from(r == fixed),
            [Missing | Intra, Pair(_)] => 3,
            [Single(a), Single(b)] => usize::from((a == fixed) != (b == fixed)),
            [Single(r), Pair(_)] => 2 + usize::from(r == fixed),
            [Pair(_), Pair(_)] => 4,
            _ => unreachable!("ordered neighbors"),
        }
    }

    /// Choice of the variable reference given the other, fixed one.
    fn variable(self, pair: &Compound) -> usize {
        let [first, second] = pair.choices;
        let index = pair.index;
        match self.0 {
            [_, Missing | Intra] => 2,
            [Missing, Single(r)] => 3 * usize::from(r != second),
            [Missing, Pair(p)] => 4 * usize::from(p[index] != second),
            [Intra, Single(r)] => 1 + 2 * usize::from(r != second),
            [Intra, Pair(p)] => 1 + 2 * usize::from(p[index] != second),
            [Single(a), Single(b)] => {
                if a == b {
                    if a == second { 0 } else { 3 }
                } else if [a, b].contains(&pair.fixed) && [a, b].contains(&first) {
                    4
                } else {
                    1
                }
            }
            [Single(r), Pair(p)] => match (r == second, p[index] == second) {
                (true, true) => 0,
                (false, true) => 1,
                (true, false) => 2,
                (false, false) => 4,
            },
            [Pair(a), Pair(b)] => {
                if a[index] != b[index] {
                    2
                } else if a[index] == second {
                    0
                } else {
                    4
                }
            }
            _ => unreachable!("ordered neighbors"),
        }
    }

    /// First single-reference decision, LAST or one of the other two.
    fn last(self) -> usize {
        match self.0 {
            [_, Missing | Intra] => 2,
            [Missing | Intra, Single(r)] => 4 * usize::from(r == LAST),
            [Missing | Intra, Pair(p)] => 1 + usize::from(p.contains(&LAST)),
            [Single(a), Single(b)] => 2 * (usize::from(a == LAST) + usize::from(b == LAST)),
            [Single(r), Pair(p)] => 3 * usize::from(r == LAST) + usize::from(p.contains(&LAST)),
            [Pair(a), Pair(b)] => 1 + usize::from(a.contains(&LAST) || b.contains(&LAST)),
            _ => unreachable!("ordered neighbors"),
        }
    }

    /// Second single-reference decision, GOLDEN or ALTREF.
    fn golden(self) -> usize {
        match self.0 {
            [_, Missing | Intra] | [Missing, Single(LAST)] => 2,
            [Intra | Single(LAST), Single(LAST)] => 3,
            [Missing | Intra | Single(LAST), Single(r)] => 4 * usize::from(r == GOLDEN),
            [Missing, Pair(p)] => 3 * usize::from(p.contains(&GOLDEN)),
            [Intra | Single(LAST), Pair(p)] => 1 + 2 * usize::from(p.contains(&GOLDEN)),
            [Single(a), Single(b)] => 2 * (usize::from(a == GOLDEN) + usize::from(b == GOLDEN)),
            [Single(r), Pair(p)] => 3 * usize::from(r == GOLDEN) + usize::from(p.contains(&GOLDEN)),
            [Pair(a), Pair(b)] if a == b => 3 * usize::from(a.contains(&GOLDEN)),
            [Pair(_), Pair(_)] => 2,
            _ => unreachable!("ordered neighbors"),
        }
    }
}
