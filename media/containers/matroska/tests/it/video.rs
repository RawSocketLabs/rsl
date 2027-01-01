//! What a track entry says of its pictures.

use media_matroska::{
    Color, ColorRange, Crop, Display, ErrorKind, Gamut, Id, Luminance, Projection, Shape, Siting,
    Unit, Video,
};

use crate::build::*;
use crate::read::{Pick, Read};

/// What is read from a Video element of 640 by 480 pixels with these elements in it besides: the elements
/// that are only listed, and the kinds of fault.
fn read(extra: impl AsRef<[u8]>) -> (Video, Vec<Id>, Vec<ErrorKind>) {
    let size = bytes![uint(Id::PIXEL_WIDTH, 640), uint(Id::PIXEL_HEIGHT, 480)];
    let entry = bytes![track(5), el(Id::VIDEO, bytes![size, extra])];
    let events = Read::all(&file(bytes![info(), tracks(entry)]));
    let [track] = events.tracks()[..] else {
        panic!("{events:?}")
    };
    let faults = events.faults();
    (
        track.video.expect("a Video element"),
        track.other.iter().map(|other| other.id).collect(),
        faults.iter().map(|fault| fault.kind.clone()).collect(),
    )
}

fn double(id: Id, value: f64) -> Bytes {
    el(id, value.to_be_bytes())
}

fn single(id: Id, value: f32) -> Bytes {
    el(id, value.to_be_bytes())
}

/// The x and y of red, green, blue and white, in that order.
const GAMUT: [Id; 8] = [
    Id::PRIMARY_R_CHROMATICITY_X,
    Id::PRIMARY_R_CHROMATICITY_Y,
    Id::PRIMARY_G_CHROMATICITY_X,
    Id::PRIMARY_G_CHROMATICITY_Y,
    Id::PRIMARY_B_CHROMATICITY_X,
    Id::PRIMARY_B_CHROMATICITY_Y,
    Id::WHITE_POINT_CHROMATICITY_X,
    Id::WHITE_POINT_CHROMATICITY_Y,
];

#[test]
fn a_size_is_enough() {
    assert_eq!(read(""), (Video::new(640, 480), vec![], vec![]));
}

#[test]
fn alpha_modes_are_kept_as_stored() {
    assert_eq!(read(el(Id::ALPHA_MODE, "")).0.alpha_mode, 0);
    for value in [0, 1, 2, u64::MAX] {
        let (video, other, faults) = read(uint(Id::ALPHA_MODE, value));
        assert_eq!((video.alpha_mode, other, faults), (value, vec![], vec![]));
    }
    let first = el(Id::ALPHA_MODE, "");
    let (_, _, faults) = read(bytes![first, uint(Id::ALPHA_MODE, 1)]);
    assert_eq!(faults, [ErrorKind::Duplicate(Id::ALPHA_MODE)]);
}

/// RFC 9559 sections 5.1.4.1.28.16 to 45: what is not given has a default.
#[test]
fn empty_parents_mean_the_defaults() {
    let (video, other, faults) = read(bytes![el(Id::COLOUR, ""), el(Id::PROJECTION, "")]);
    assert_eq!((other, faults), (vec![], vec![]));
    let unspecified = Color::new(2, 2, 2, ColorRange::Unspecified);
    assert_eq!(video.color, Some(unspecified));
    assert_eq!(video.projection, Some(Projection::default()));
}

#[test]
fn everything_declared() {
    let chromaticities = [0.708, 0.292, 0.17, 0.797, 0.131, 0.046, 0.3127, 0.329];
    let points = GAMUT.iter().zip(chromaticities);
    let screen = bytes![
        points
            .map(|(&id, value)| double(id, value))
            .collect::<Vec<_>>()
            .concat(),
        single(Id::LUMINANCE_MAX, 1000.0),
        double(Id::LUMINANCE_MIN, 0.005),
    ];
    let color = bytes![
        uint(Id::MATRIX_COEFFICIENTS, 9),
        uint(Id::RANGE, 1),
        uint(Id::CHROMA_SITING_HORZ, 1),
        uint(Id::CHROMA_SITING_VERT, 2),
        uint(Id::TRANSFER_CHARACTERISTICS, 16),
        uint(Id::PRIMARIES, 10),
        uint(Id::MAX_CLL, 1100),
        uint(Id::MAX_FALL, 400),
        el(Id::MASTERING_METADATA, screen),
    ];
    let projection = bytes![
        uint(Id::PROJECTION_TYPE, 1),
        el(Id::PROJECTION_PRIVATE, [0; 20]),
        single(Id::PROJECTION_POSE_YAW, 180.0),
        double(Id::PROJECTION_POSE_PITCH, -90.0),
        double(Id::PROJECTION_POSE_ROLL, 12.5),
    ];
    let (video, other, faults) = read(bytes![
        uint(Id::PIXEL_CROP_TOP, 1),
        uint(Id::PIXEL_CROP_BOTTOM, 2),
        uint(Id::PIXEL_CROP_LEFT, 3),
        uint(Id::PIXEL_CROP_RIGHT, 4),
        uint(Id::DISPLAY_WIDTH, 16),
        uint(Id::DISPLAY_HEIGHT, 9),
        uint(Id::DISPLAY_UNIT, 3),
        el(Id::COLOUR, color),
        el(Id::PROJECTION, projection),
    ]);
    assert_eq!((other, faults), (vec![Id::PROJECTION_PRIVATE], vec![]));

    let crop = Crop {
        top: 1,
        bottom: 2,
        left: 3,
        right: 4,
    };
    assert_eq!((video.crop, video.cropped()), (crop, Some((633, 477))));
    let display = Display {
        width: 16,
        height: 9,
        unit: Unit::AspectRatio,
    };
    assert_eq!(video.display, Some(display));
    let mut color = Color::new(10, 16, 9, ColorRange::Limited);
    (color.across, color.down) = (Siting::First, Siting::Half);
    color.max_light = Some(1100);
    color.max_average_light = Some(400);
    color.gamut = Some(Gamut {
        red: [0.708, 0.292],
        green: [0.17, 0.797],
        blue: [0.131, 0.046],
        white: [0.3127, 0.329],
    });
    color.luminance = Some(Luminance {
        min: 0.005,
        max: 1000.0,
    });
    assert_eq!(video.color, Some(color));
    let projection = video.projection.expect("a Projection element");
    assert_eq!(projection.shape, Shape::Equirectangular);
    let turns = (projection.yaw, projection.pitch, projection.roll);
    assert_eq!(turns, (180.0, -90.0, 12.5));
}

/// RFC 9559 tables 8 and 9: only a size in pixels has a default, and that is after cropping.
#[test]
fn half_a_display_size() {
    let width = || uint(Id::DISPLAY_WIDTH, 800);
    let (video, other, _) = read(bytes![width(), uint(Id::PIXEL_CROP_TOP, 60)]);
    let shown = video
        .display
        .map(|shown| (shown.width, shown.height, shown.unit));
    assert_eq!((shown, other), (Some((800, 420, Unit::Pixels)), vec![]));

    let (video, other, faults) = read(bytes![width(), uint(Id::DISPLAY_UNIT, 1)]);
    assert_eq!((video.display, faults), (None, vec![]));
    assert_eq!(other, [Id::DISPLAY_WIDTH, Id::DISPLAY_UNIT]);

    // ffmpeg says only this of pictures whose shape it does not know.
    let (video, other, faults) = read(uint(Id::DISPLAY_UNIT, 4));
    assert_eq!((video.display, faults), (None, vec![]));
    assert_eq!(other, [Id::DISPLAY_UNIT]);

    // An empty one means the default.
    let (video, other, faults) = read(bytes![width(), el(Id::DISPLAY_HEIGHT, "")]);
    let shown = video.display.map(|shown| (shown.width, shown.height));
    assert_eq!((shown, other, faults), (Some((800, 480)), vec![], vec![]));

    // Nothing is left to show.
    let (video, other, _) = read(bytes![width(), uint(Id::PIXEL_CROP_TOP, 480)]);
    assert_eq!((video.display, video.cropped()), (None, None));
    assert_eq!(other, [Id::DISPLAY_WIDTH]);
}

/// A file may give only some of them. That is no fault, but it has to be noticed.
#[test]
fn incomplete_sets_are_listed() {
    let screen = bytes![
        double(Id::WHITE_POINT_CHROMATICITY_X, 0.3),
        double(Id::LUMINANCE_MAX, 1000.0)
    ];
    let screen = el(Id::MASTERING_METADATA, screen);
    let (video, other, faults) = read(el(Id::COLOUR, screen));
    assert_eq!(faults, []);
    let color = video.color.expect("a Colour element");
    assert_eq!((color.gamut, color.luminance), (None, None));
    assert_eq!(other, [Id::WHITE_POINT_CHROMATICITY_X, Id::LUMINANCE_MAX]);
}

/// The numbers of the elements are those of RFC 9559 sections 5.1.4.1.28 to 5.1.4.1.28.46.
#[test]
fn elements_have_the_numbers_of_the_standard() {
    let mut entry = track(5);
    entry.extend(b"\xE0\xC9\xB0\x82\x02\x80\xBA\x82\x01\xE0");
    entry.extend(b"\x54\xBB\x81\x01\x54\xAA\x81\x02\x54\xCC\x81\x03\x54\xDD\x81\x04");
    entry.extend(b"\x54\xB0\x81\x10\x54\xBA\x81\x09\x54\xB2\x81\x03");
    entry.extend(b"\x55\xB0\x98\x55\xB7\x81\x02\x55\xB8\x81\x01\x55\xB1\x81\x09\x55\xB9\x81\x01\x55\xBA\x81\x10\x55\xBB\x81\x0A");
    entry.extend(b"\x76\x70\x87\x76\x75\x84\x42\xB4\0\0");
    let events = Read::all(&file(bytes![info(), tracks(entry)]));
    assert_eq!(events.faults().len(), 0);
    let mut expected = Video::new(640, 480);
    expected.crop = Crop {
        top: 1,
        bottom: 2,
        left: 3,
        right: 4,
    };
    expected.display = Some(Display {
        width: 16,
        height: 9,
        unit: Unit::AspectRatio,
    });
    let mut color = Color::new(10, 16, 9, ColorRange::Limited);
    (color.across, color.down) = (Siting::Half, Siting::First);
    expected.color = Some(color);
    let mut projection = Projection::default();
    projection.roll = 90.0;
    expected.projection = Some(projection);
    assert_eq!(events.tracks()[0].video, Some(expected));
}

#[test]
fn values_out_of_range_are_faults() {
    let screen = |inside| el(Id::COLOUR, el(Id::MASTERING_METADATA, inside));
    let turned = |id, degrees| (id, el(Id::PROJECTION, double(id, degrees)));
    let point = Id::PRIMARY_R_CHROMATICITY_X;
    for (id, extra) in [
        (Id::DISPLAY_WIDTH, uint(Id::DISPLAY_WIDTH, 0)),
        (Id::PIXEL_CROP_TOP, uint(Id::PIXEL_CROP_TOP, 1 << 32)),
        (Id::PRIMARIES, el(Id::COLOUR, uint(Id::PRIMARIES, 1 << 16))),
        (point, screen(double(point, 1.01))),
        (point, screen(double(point, -0.01))),
        (
            Id::LUMINANCE_MIN,
            screen(double(Id::LUMINANCE_MIN, f64::INFINITY)),
        ),
        turned(Id::PROJECTION_POSE_YAW, 180.1),
        turned(Id::PROJECTION_POSE_PITCH, -90.1),
        turned(Id::PROJECTION_POSE_ROLL, f64::NAN),
    ] {
        let (_, _, faults) = read(extra);
        assert_eq!(faults, [ErrorKind::BadValue(id)], "{id}");
    }
}
