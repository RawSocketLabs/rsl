//! The filters that run over a frame once all its tiles are decoded (sections 7.14 to 7.17).

mod edges;
mod guided;
mod restore;
mod ringing;
mod widen;

use alloc::vec::Vec;

use media_picture::Frame as Canvas;

use self::edges::Smoother;
use self::restore::Stripes;
use self::ringing::{Cleaner, Rows};
use self::widen::Widener;
use crate::tile::{Pixel, State, buffer};
use crate::{Error, Frame};

/// Space for filtering, reserved with the frame so that finishing it never needs another allocation.
#[derive(Debug)]
pub(super) struct Work<S> {
    /// A row of blocks in each plane as they were before CDEF.
    before: Vec<Rows>,

    /// The rows around stripe boundaries that restoration needs before CDEF and after upscaling.
    stripes: [Option<Stripes<S>>; 3],

    /// A coded row while widening, then a stripe of one plane during restoration.
    scratch: Vec<S>,
}

impl<S: Pixel> Work<S> {
    pub(super) fn new(frame: &Frame, left: &mut u64) -> Result<Self, Error> {
        let mut before = Vec::new();
        let mut stripes = [None, None, None];
        let mut samples = if frame.size.superres_denominator == 8 {
            0
        } else {
            4 * frame.size.columns() as usize
        };
        for (plane, stripe) in stripes
            .iter_mut()
            .enumerate()
            .take(frame.sequence.layout.planes())
        {
            if frame.cdef.is_some() {
                before.push(Rows::new(frame, plane, left)?);
            }
            if frame
                .restoration
                .is_some_and(|settings| settings.planes[plane].is_some())
            {
                let rows = Stripes::new(frame, plane, left)?;
                samples = samples.max(rows.scratch());
                *stripe = Some(rows);
            }
        }
        Ok(Self {
            before,
            stripes,
            scratch: buffer(samples, S::default(), left)?,
        })
    }
}

impl<S: Pixel> State<S> {
    /// Filters the frame. The result is as wide as it is shown.
    pub(crate) fn finish(mut self, frame: &Frame) -> Canvas<S> {
        let picture = &mut self.picture;
        let work = &mut self.work;
        let wider = frame.size.superres_denominator != 8;

        // Missing blocks have no transforms or filter settings. Only widening is independent of those.
        if !self.has_gaps {
            if frame.loop_filter.levels != [0; 2] {
                Smoother::new(frame, &self.blocks).smooth(picture);
            }
            for (plane, stripe) in work.stripes.iter_mut().enumerate() {
                if let Some(stripe) = stripe {
                    let scale = wider.then(|| Widener::new(frame, plane));
                    stripe.keep(picture, plane, scale.as_ref());
                }
            }
            if let Some(settings) = &frame.cdef {
                let cleaner = Cleaner::new(frame, settings, &self.blocks, &self.cdef);
                cleaner.clean(picture, &mut work.before);
            }
        }
        for plane in 0..frame.sequence.layout.planes() {
            if wider {
                let widener = Widener::new(frame, plane);
                let gaps = self.has_gaps.then_some(&self.blocks);
                widener.widen(picture, plane, &mut work.scratch, gaps);
            }
            if !self.has_gaps
                && let (Some(stripe), Some(units)) = (&work.stripes[plane], &self.units[plane])
            {
                stripe.restore(picture, plane, units, &mut work.scratch);
            }
        }
        self.picture
    }
}
