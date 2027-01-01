//! How the pictures of a track are to be shown.

use media_isobmff::Code;
use media_matroska::{ColorRange, Crop, Shape as Sphere, Siting as Position, Unit, Video};
use media_picture::{Color, Edges, Format, Range, Rendering, Siting, Turn};

use crate::coding::Coding;
use crate::look::Look;
use crate::orientation::Orientation;
use crate::{Codec, Matroska, Mp4, Refusal};

/// How the container says that pictures are to be shown.
pub(crate) struct View {
    video: Video,

    shape: Shape,

    /// An explicit clean aperture, even if it covers the entire frame.
    aperture: bool,

    /// A clean aperture that cannot be expressed as a crop to whole pixels.
    unresolved_aperture: bool,

    /// Container-only scaling or ambiguous display metadata that cannot
    /// accompany the coded pictures into an elementary stream.
    needs_container: bool,

    /// Chroma positions supplied by the selected entry, in stored coordinates.
    chroma: Option<(Position, Position)>,
}

/// What a container says of the shape of pictures.
enum Shape {
    /// How wide and how high a pixel is.
    Pixel(u32, u32),

    /// How wide and how high the whole picture is, compared with each other.
    Whole(u32, u32),

    Unsaid,
}

/// How large a new picture may be.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Bounds {
    pub(super) width: Option<u32>,
    pub(super) height: Option<u32>,
}

impl View {
    /// One flat, progressive picture per sample. Used when the output has
    /// no way to carry the file's field, stereo or projection metadata.
    pub(crate) fn flat_mp4(
        stored: &Mp4,
        index: usize,
        number: usize,
    ) -> Result<(Self, &media_isobmff::Entry), Refusal> {
        let view = Self::of_mp4(stored, index, number)?;
        let entry = &stored.tracks[index].entries[number];

        // QuickTime field handling. Only one field per picture
        // is progressive. Never discard ambiguous field declarations.
        let fields = Code(*b"fiel");
        if entry.atoms.iter().filter(|a| a.code == fields).count() > 1
            || entry
                .get(fields)
                .is_some_and(|bytes| !matches!(bytes, [1, _]))
        {
            return Err(Refusal::VideoDisplay);
        }

        // Spherical Video V2. A monoscopic st3d is the only
        // layout that needs no projection or stereo signalling.
        let stereo = Code(*b"st3d");
        if entry.atoms.iter().any(|a| a.code == Code(*b"sv3d"))
            || entry.atoms.iter().filter(|a| a.code == stereo).count() > 1
            || entry.get(stereo).is_some_and(|bytes| bytes != [0; 5])
        {
            return Err(Refusal::VideoDisplay);
        }
        Ok((view, entry))
    }

    /// That of the track at `index` with this one of its setups.
    pub(crate) fn of_mp4(stored: &Mp4, index: usize, setup: usize) -> Result<Self, Refusal> {
        let track = &stored.tracks[index];
        let entry = track.entries.get(setup);
        let entry = entry.ok_or_else(|| Refusal::Setup("video".into()))?;
        if matches!(
            &entry.original.unwrap_or(entry.codec).0,
            b"dav1" | b"dvh1" | b"dvhe"
        ) || [*b"dvcC", *b"dvvC"]
            .into_iter()
            .any(|tag| entry.get(Code(tag)).is_some_and(Coding::needs_dolby))
        {
            return Err(Refusal::Undecoded("Dolby Vision".into()));
        }
        let look = Look::of(entry, track, &stored.movie)?;
        let shape = match (look.aspect, look.video.display) {
            (Some([across, down]), _) => Shape::Pixel(across, down),
            (None, Some(display)) => Shape::Whole(display.width, display.height),
            // That they are square would only be a guess.
            (None, None) => Shape::Unsaid,
        };
        let chroma = look
            .video
            .color
            .filter(|_| Codec::of_entry(entry) == Codec::Vp9)
            .map(|color| (color.across, color.down));
        let aperture = entry
            .atoms
            .iter()
            .any(|atom| atom.code == Code(*b"clap") && look.used.contains(&atom.at));
        let unresolved_aperture = entry
            .atoms
            .iter()
            .any(|atom| atom.code == Code(*b"clap") && !look.used.contains(&atom.at));

        // A square pasp does not cancel the size requested in tkhd.
        // Dimensions are exact 16.16 values. Zero on both axes leaves them unspecified.
        let has_size = track.width != 0.0 || track.height != 0.0;
        let different = |shown: f64, stored: u32| shown.total_cmp(&f64::from(stored)).is_ne();
        let resized = has_size
            && (different(track.width, look.video.width)
                || different(track.height, look.video.height));

        // A transport stream has no movie or track transform. Check
        // translation and perspective too, even with an upright image.
        let placed = |matrix| matrix != [0; 9] && matrix != media_isobmff::Track::UPRIGHT;
        let needs_container = resized
            || placed(track.matrix)
            || placed(stored.movie.matrix)
            || entry.atoms.iter().any(|atom| {
                matches!(&atom.code.0, b"pasp" | b"colr") && !look.used.contains(&atom.at)
            });
        Ok(Self {
            needs_container,
            aperture,
            unresolved_aperture,
            video: look.video,
            shape,
            chroma,
        })
    }

    pub(crate) fn of_matroska(
        stored: &Matroska,
        index: usize,
        setup: Option<&[u8]>,
    ) -> Result<Self, Refusal> {
        let track = &stored.tracks[index];
        if track.additions.iter().any(Coding::is_only_dolby) {
            return Err(Refusal::Undecoded("Dolby Vision".into()));
        }
        let video = track.video;
        let video = video.ok_or_else(|| Refusal::Setup("video".into()))?;
        let display = video.display.filter(|display| {
            let is_size = !matches!(display.unit, Unit::Unknown | Unit::Other(_));
            is_size && display.width > 0 && display.height > 0
        });
        let shape = display.map_or(Shape::Unsaid, |display| {
            Shape::Whole(display.width, display.height)
        });
        let chroma = if track.codec == "V_VP9" {
            // Match the priority used when moving this track to MP4. A specific
            // chroma layout in CodecPrivate takes precedence over the track fields.
            match Coding::vp9_facts(setup.unwrap_or_default())[3] {
                Some(0) => Some((Position::First, Position::Half)),
                Some(1) => Some((Position::First, Position::First)),
                _ => video.color.map(|color| (color.across, color.down)),
            }
        } else {
            video.color.map(|color| (color.across, color.down))
        };
        Ok(Self {
            needs_container: false,
            aperture: false,
            unresolved_aperture: false,
            video,
            shape,
            chroma,
        })
    }

    /// `WebM` may give one axis without the other. VP9 defaults to the first column,
    /// and the first row for 4:2:0 or the middle for 4:4:0.
    fn siting(&self, fallback: Siting) -> Siting {
        let Some((across, down)) = self.chroma else {
            return Siting::Unspecified;
        };
        if (across, down) == (Position::Unspecified, Position::Unspecified) {
            return Siting::Unspecified;
        }
        let centered = match across {
            Position::First => false,
            Position::Half => true,
            _ => matches!(fallback, Siting::Center | Siting::Top | Siting::Bottom),
        };
        if down == Position::Unspecified && matches!(fallback, Siting::BottomLeft | Siting::Bottom)
        {
            return if centered {
                Siting::Bottom
            } else {
                Siting::BottomLeft
            };
        }
        let first_row = match down {
            Position::First => true,
            Position::Half => false,
            _ => matches!(fallback, Siting::TopLeft | Siting::Top),
        };
        match (centered, first_row) {
            (false, true) => Siting::TopLeft,
            (false, false) => Siting::Left,
            (true, true) => Siting::Top,
            (true, false) => Siting::Center,
        }
    }

    /// The size that it says pictures are stored with.
    pub(super) const fn stored(&self) -> (u32, u32) {
        (self.video.width, self.video.height)
    }

    /// What it says of the colors.
    pub(super) fn color(&self) -> Color {
        let Some(color) = &self.video.color else {
            return Color::UNKNOWN;
        };
        // What is beyond a byte means nothing in H.273, and nor does 255.
        let number = |number: u16| u8::try_from(number).unwrap_or(u8::MAX);
        Color {
            primaries: number(color.primaries),
            transfer: number(color.transfer),
            matrix: number(color.matrix),
            range: match color.range {
                ColorRange::Limited => Range::Limited,
                ColorRange::Full => Range::Full,
                _ => Range::Unspecified,
            },
        }
    }

    /// The decoder has already applied the conformance window. A further
    /// display window is relative to that picture and yields to a track crop.
    pub(super) fn default_window(&mut self, size: (u32, u32), window: Option<Edges>) {
        if !self.aperture
            && self.video.crop == Crop::default()
            && let Some(edges) = window
        {
            (self.video.width, self.video.height) = size;
            self.video.crop = Crop {
                left: edges.left,
                right: edges.right,
                top: edges.top,
                bottom: edges.bottom,
            };
        }
    }

    /// Width and height of what is left of a picture of `size` without the edges that are not to be shown. `None` if they
    /// can't be told, as the container has pictures of another size, or nothing would be left.
    pub(super) fn cropped(&self, size: (u32, u32)) -> Option<(u32, u32)> {
        if !self.aperture && self.video.crop == Crop::default() {
            return Some(size);
        }
        let is_known = size == self.stored();
        self.video.cropped().filter(|_| is_known)
    }

    /// What to make of a picture of this `format`, whose `pixels` have this shape if the container says nothing else: how much
    /// wider than high they are.
    pub(super) fn rendering(
        &self,
        format: &Format,
        pixels: Option<(u64, u64)>,
        most: Bounds,
    ) -> Result<Rendering, Refusal> {
        let size = (format.width, format.height);
        let crop = self.video.crop;
        let cropped = self.cropped(size);
        let hidden = cropped.map_or_else(Edges::default, |_| Edges {
            left: crop.left,
            right: crop.right,
            top: crop.top,
            bottom: crop.bottom,
        });
        let (width, height) = cropped.unwrap_or(size);

        let (across, down) = pixels
            .filter(|&(across, down)| across > 0 && down > 0)
            .unwrap_or((1, 1));

        // In AV1 and VP9 each factor is at most 65536 squared. Width and height fit in 32 bits.
        let of_pixel = |across, down| (u64::from(width) * across, u64::from(height) * down);
        let shape = match self.shape {
            Shape::Pixel(across, down) => of_pixel(u64::from(across), u64::from(down)),
            Shape::Whole(width, height) => (width.into(), height.into()),
            Shape::Unsaid => of_pixel(across, down),
        };

        let mut rendering = most.rendering((width, height), shape, hidden, self.orientation()?);
        rendering.source_siting = self.siting(format.siting);
        Ok(rendering)
    }

    /// What a new bitstream has to signal when carrying the samples unchanged.
    pub(crate) fn for_encoding(
        &self,
        format: &Format,
        pixels: Option<(u64, u64)>,
    ) -> Result<Format, Refusal> {
        let size = (format.width, format.height);
        let square = match self.shape {
            Shape::Unsaid => pixels.is_none_or(|(x, y)| x == y),
            Shape::Pixel(x, y) => x == y,
            Shape::Whole(w, h) => {
                u64::from(w) * u64::from(format.height) == u64::from(h) * u64::from(format.width)
            }
        };
        if !square
            || self.unresolved_aperture
            || self.chroma.is_some_and(|(x, y)| {
                matches!(x, Position::Other(_)) || matches!(y, Position::Other(_))
            })
            || self.video.alpha_mode != 0
            || self.orientation()? != Orientation::default()
            || self.cropped(size) != Some(size)
        {
            return Err(Refusal::VideoDisplay);
        }
        let mut output = *format;
        output.color = self.color().or(format.color);
        let siting = self.siting(format.siting);
        if siting != Siting::Unspecified {
            output.siting = siting;
        }
        Ok(output)
    }

    /// Remuxing cannot bake the container's overrides into the picture.
    pub(crate) fn for_transport(
        &self,
        format: &Format,
        pixels: Option<(u64, u64)>,
    ) -> Result<(), Refusal> {
        if self.needs_container
            || self.stored() != (format.width, format.height)
            || pixels.is_some_and(|(x, y)| x != y)
            || self.for_encoding(format, pixels)? != *format
        {
            return Err(Refusal::TransportDisplay);
        }
        Ok(())
    }

    fn orientation(&self) -> Result<Orientation, Refusal> {
        /// A part of a degree that no one means.
        const NEAR: f64 = 1e-6;

        let projection = self.video.projection.as_ref();
        // Those of a sphere are shown as they are stored, as a flat picture has no better way to show one.
        let Some(projection) = projection.filter(|projection| projection.shape == Sphere::Flat)
        else {
            return Ok(Orientation::default());
        };
        let is_near = |angle: f64, other: f64| (angle - other).abs() < NEAR;
        let is_mirrored = is_near(projection.yaw.abs(), 180.0);
        let is_flat =
            is_near(projection.pitch, 0.0) && (is_mirrored || is_near(projection.yaw, 0.0));
        // It counts counterclockwise.
        let roll = projection.roll.rem_euclid(360.0);
        let turns = [
            (0.0, Turn::None),
            (90.0, Turn::ThreeQuarters),
            (180.0, Turn::Half),
            (270.0, Turn::Quarter),
            (360.0, Turn::None),
        ];
        let turn = turns.into_iter().find(|&(angle, _)| is_near(roll, angle));
        let (_, turn) = turn.filter(|_| is_flat).ok_or(Refusal::Placement)?;
        Ok(Orientation { is_mirrored, turn })
    }
}

impl Bounds {
    /// What to make of a picture that has this `size` without its `hidden` edges, and is to be shown in this `shape`, a
    /// width and a height, before it is turned. It never gets larger.
    pub(super) fn rendering(
        self,
        size: (u32, u32),
        shape: (u64, u64),
        hidden: Edges,
        orientation: Orientation,
    ) -> Rendering {
        let is_on_side = matches!(orientation.turn, Turn::Quarter | Turn::ThreeQuarters);
        let most = if is_on_side {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        };
        let most = (
            size.0.min(most.0.unwrap_or(u32::MAX)),
            size.1.min(most.1.unwrap_or(u32::MAX)),
        );
        let (width, height) = Self::fit(shape, most);
        let mut rendering = if is_on_side {
            Rendering::new(height, width)
        } else {
            Rendering::new(width, height)
        };
        rendering.hidden = hidden;
        rendering.is_mirrored = orientation.is_mirrored;
        rendering.turn = orientation.turn;
        rendering
    }

    /// The largest size of this `shape`, a width and a height, that is at most `most`.
    fn fit(shape: (u64, u64), most: (u32, u32)) -> (u32, u32) {
        let shape = (u128::from(shape.0), u128::from(shape.1));
        let (width, height) = (u128::from(most.0), u128::from(most.1));
        let round = |above: u128, below: u128, most: u32| {
            let rounded = (2 * above + below) / (2 * below);
            u32::try_from(rounded).unwrap_or(most).clamp(1, most)
        };
        if shape.0 * height >= shape.1 * width {
            (most.0, round(width * shape.1, shape.0, most.1))
        } else {
            (round(height * shape.0, shape.1, most.0), most.1)
        }
    }
}
