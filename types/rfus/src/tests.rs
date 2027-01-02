use super::*;

#[test]
fn raw_units_round_trip_without_a_codec() {
    for value in [0, 1, u64::MAX] {
        assert_eq!(u64::from(Hertz::from(value)), value);
        assert_eq!(u64::from(FrequencyHz::from(value)), value);
    }
    for value in [0, 1, u32::MAX] {
        assert_eq!(u32::from(SampleRateSps::from(value)), value);
    }
}

#[test]
fn parses_frequency_suffixes_case_insensitively() {
    assert_eq!("1mhz".parse::<FrequencyHz>().unwrap().hz(), 1_000_000);
    assert_eq!("1 MHz".parse::<FrequencyHz>().unwrap().hz(), 1_000_000);
    assert_eq!("1M".parse::<FrequencyHz>().unwrap().hz(), 1_000_000);
    assert_eq!("1.5MHz".parse::<FrequencyHz>().unwrap().hz(), 1_500_000);
    assert_eq!("450.5m".parse::<FrequencyHz>().unwrap().hz(), 450_500_000);
    assert_eq!("1_000_000".parse::<FrequencyHz>().unwrap().hz(), 1_000_000);
    assert_eq!("7g".parse::<FrequencyHz>().unwrap().hz(), 7_000_000_000);
    assert!("2msps".parse::<FrequencyHz>().is_err());
}

#[test]
fn parses_sample_rate_suffixes() {
    assert_eq!("2msps".parse::<SampleRateSps>().unwrap().sps(), 2_000_000);
    assert_eq!("2 MS/s".parse::<SampleRateSps>().unwrap().sps(), 2_000_000);
    assert_eq!("2mhz".parse::<SampleRateSps>().unwrap().sps(), 2_000_000);
    assert_eq!("500ksps".parse::<SampleRateSps>().unwrap().sps(), 500_000);
    assert_eq!(
        "1_000_000".parse::<SampleRateSps>().unwrap().sps(),
        1_000_000
    );
}

#[test]
fn parses_unbounded_hertz_for_bandwidths() {
    assert_eq!("12.5khz".parse::<Hertz>().unwrap().hz(), 12_500);
    assert_eq!(parse_hertz_u32("12500").unwrap(), 12_500);
}

#[test]
fn parses_frequency_ranges() {
    let range = "1mhz-20mhz".parse::<FrequencyRange>().unwrap();
    assert_eq!(range.lower().hz(), 1_000_000);
    assert_eq!(range.upper().hz(), 20_000_000);
    assert_eq!(
        "1m,2m".parse::<FrequencyRange>().unwrap().canonical(),
        "1000000,2000000"
    );
    assert_eq!(
        "400_000_000, 520_000_000"
            .parse::<FrequencyRange>()
            .unwrap()
            .canonical(),
        "400000000,520000000"
    );
}

#[test]
fn parses_scan_targets() {
    assert!(matches!(
        "450m".parse::<ScanTarget>().unwrap(),
        ScanTarget::Static(_)
    ));

    match "1m-2m; 400m-520m".parse::<ScanTarget>().unwrap() {
        ScanTarget::Ranges(ranges) => {
            let ranges = ranges.as_slice();
            assert_eq!(ranges.len(), 2);
            assert_eq!(ranges[0].lower().hz(), 1_000_000);
            assert_eq!(ranges[1].upper().hz(), 520_000_000);
        }
        ScanTarget::Static(_) => panic!("expected ranges"),
    }
}

#[test]
fn rejects_invalid_ranges() {
    assert_eq!(
        "2m-1m".parse::<FrequencyRange>().unwrap_err(),
        ParseUnitError::InvalidRange {
            lower: 2_000_000,
            upper: 1_000_000,
        }
    );
    assert!("1m".parse::<FrequencyRange>().is_err());
    assert_eq!(
        "1m-1m".parse::<FrequencyRange>().unwrap_err(),
        ParseUnitError::InvalidRange {
            lower: 1_000_000,
            upper: 1_000_000,
        }
    );
}

#[test]
fn reports_specific_scalar_errors() {
    assert_eq!(
        "2msps".parse::<FrequencyHz>().unwrap_err(),
        ParseUnitError::UnknownUnit("msps".to_string())
    );
    assert_eq!(
        "2widgets".parse::<FrequencyHz>().unwrap_err(),
        ParseUnitError::UnknownUnit("widgets".to_string())
    );
    assert_eq!(
        "1.0000001hz".parse::<Hertz>().unwrap_err(),
        ParseUnitError::NonInteger("1.0000001".to_string())
    );
    assert_eq!(
        "_mhz".parse::<Hertz>().unwrap_err(),
        ParseUnitError::InvalidNumber("_".to_string())
    );
}

#[test]
fn rejects_empty_range_lists() {
    assert_eq!(
        FrequencyRanges::new(Vec::new()).unwrap_err(),
        ParseUnitError::EmptyRanges
    );
}

#[test]
fn requires_semicolons_between_ranges() {
    assert!("1m-2m 3m-4m".parse::<ScanTarget>().is_err());

    match "1m-2m;".parse::<ScanTarget>().unwrap() {
        ScanTarget::Ranges(ranges) => assert_eq!(ranges.as_slice().len(), 1),
        ScanTarget::Static(_) => panic!("expected ranges"),
    }
}

#[test]
fn accepts_whitespace_around_numbers_units_and_separators() {
    assert_eq!(
        "\t2 MS/s\n".parse::<SampleRateSps>().unwrap().sps(),
        2_000_000
    );
    assert_eq!(
        " 1 MHz , 2 MHz "
            .parse::<FrequencyRange>()
            .unwrap()
            .canonical(),
        "1000000,2000000"
    );
}

#[test]
fn validates_underscore_and_decimal_literals() {
    assert_eq!("1_000.5khz".parse::<Hertz>().unwrap().hz(), 1_000_500);
    assert_eq!("0.2MS/s".parse::<SampleRateSps>().unwrap().sps(), 200_000);
    assert_eq!(
        "1__000mhz".parse::<Hertz>().unwrap_err(),
        ParseUnitError::InvalidNumber("1__000".to_string())
    );
    assert_eq!(
        "1_mhz".parse::<Hertz>().unwrap_err(),
        ParseUnitError::InvalidNumber("1_".to_string())
    );
}

#[test]
fn reports_overflow_and_u32_bounds() {
    assert_eq!(
        parse_hertz_u32("4294967296hz").unwrap_err(),
        ParseUnitError::OutOfRange {
            value: 4_294_967_296,
            min: 0,
            max: u64::from(u32::MAX),
            unit: "Hz",
        }
    );
    assert_eq!(
        "18446744073709551616hz".parse::<Hertz>().unwrap_err(),
        ParseUnitError::Overflow {
            value: "18446744073709551616".to_string(),
            unit: "Hz",
        }
    );
    assert_eq!(
        "18446744073709552k".parse::<FrequencyHz>().unwrap_err(),
        ParseUnitError::Overflow {
            value: "18446744073709552".to_string(),
            unit: "Hz",
        },
        "overflow must report the literal, not a fabricated value"
    );
    assert_eq!(
        "4294967296".parse::<SampleRateSps>().unwrap_err(),
        ParseUnitError::OutOfRange {
            value: 4_294_967_296,
            min: 0,
            max: u64::from(u32::MAX),
            unit: "S/s",
        }
    );
}

#[test]
fn public_parse_helpers_match_from_str() {
    assert_eq!(parse_frequency_hz("450m").unwrap(), 450_000_000);
    assert_eq!(parse_sample_rate_sps("2msps").unwrap(), 2_000_000);
    assert_eq!(
        parse_frequency_range("1m-2m").unwrap().canonical(),
        "1000000,2000000"
    );
    assert_eq!(parse_frequency_ranges("1m-2m;3m-4m").unwrap().len(), 2);
    assert_eq!(
        parse_frequency_ranges("450m").unwrap_err(),
        ParseUnitError::NotARange(450_000_000)
    );
}

#[cfg(feature = "serde")]
#[test]
fn serde_accepts_dense_and_explicit_scan_targets() {
    assert!(matches!(
        serde_json::from_str::<ScanTarget>(r#""450m""#).unwrap(),
        ScanTarget::Static(_)
    ));
    match serde_json::from_str::<ScanTarget>(
        r#"{ "ranges": [{ "lower": "400m", "upper": "520m" }] }"#,
    )
    .unwrap()
    {
        ScanTarget::Ranges(ranges) => {
            let range = ranges.as_slice()[0];
            assert_eq!(range.lower().hz(), 400_000_000);
            assert_eq!(range.upper().hz(), 520_000_000);
        }
        ScanTarget::Static(_) => panic!("expected ranges"),
    }
}

#[cfg(feature = "serde")]
#[test]
fn serde_round_trips_hertz_like_the_other_scalars() {
    let bandwidth: Hertz = serde_json::from_str(r#""12.5khz""#).unwrap();
    assert_eq!(bandwidth.hz(), 12_500);
    assert_eq!(serde_json::to_string(&bandwidth).unwrap(), "12500");
    assert_eq!(serde_json::from_str::<Hertz>("12500").unwrap(), bandwidth);
}

#[cfg(feature = "serde")]
#[test]
fn serde_rejects_empty_range_lists() {
    let error = serde_json::from_str::<FrequencyRanges>("[]").unwrap_err();
    assert!(
        error.to_string().contains("at least one range"),
        "an empty list must fail on the EmptyRanges rule, got: {error}"
    );
    assert!(
        serde_json::from_str::<ScanTarget>(r#"{ "ranges": [] }"#).is_err(),
        "a scan target must carry at least one range"
    );
}

#[cfg(feature = "serde")]
#[test]
fn serde_rejects_sequence_form_ranges_in_json() {
    assert!(
        serde_json::from_str::<FrequencyRange>("[1000000, 2000000]").is_err(),
        "0.1.0 accepted only a range string or a {{ lower, upper }} map"
    );
}

/// Characterization: the JSON wire format as written by rfus 0.1.0 (verified
/// byte-identical against 0.1.0 on 2026-10-12). Change these strings only with
/// a deliberate, breaking format change.
#[cfg(feature = "serde")]
#[test]
fn serde_json_output_matches_0_1_0() {
    let range =
        FrequencyRange::new(FrequencyHz::new(1_000_000), FrequencyHz::new(2_000_000)).unwrap();
    assert_eq!(
        serde_json::to_string(&range).unwrap(),
        r#"{"lower":1000000,"upper":2000000}"#
    );
    assert_eq!(
        serde_json::to_string(&ScanTarget::Static(FrequencyHz::new(450_000_000))).unwrap(),
        r#"{"static_frequency":450000000}"#
    );
    let ranges = ScanTarget::Ranges(FrequencyRanges::new(vec![range]).unwrap());
    assert_eq!(
        serde_json::to_string(&ranges).unwrap(),
        r#"{"ranges":[{"lower":1000000,"upper":2000000}]}"#
    );
    assert_eq!(
        serde_json::to_string(&SampleRateSps::new(2_000_000)).unwrap(),
        "2000000"
    );
}

#[cfg(feature = "serde")]
#[test]
fn serde_checks_numeric_boundaries() {
    assert_eq!(
        serde_json::from_str::<SampleRateSps>("200000")
            .unwrap()
            .sps(),
        200_000
    );
    assert!(serde_json::from_str::<SampleRateSps>("4294967296").is_err());
    assert!(
        serde_json::from_str::<FrequencyRange>(r#"{ "lower": 2000000, "upper": 1000000 }"#)
            .is_err()
    );
}

/// Serde behaviour that depends on the data format: TOML-style signed integers
/// and non-self-describing binary formats.
#[cfg(feature = "serde")]
mod serde_formats {
    use serde::de::Error as _;
    use serde::de::value::{Error, I64Deserializer, SeqDeserializer};
    use serde::de::{self, IntoDeserializer, Visitor};
    use serde::{Deserialize, Deserializer, forward_to_deserialize_any};

    use super::*;

    #[test]
    fn accepts_signed_integers_from_toml_style_formats() {
        let frequency: I64Deserializer<Error> = 450_000_000_i64.into_deserializer();
        assert_eq!(
            FrequencyHz::deserialize(frequency).unwrap().hz(),
            450_000_000
        );

        let rate: I64Deserializer<Error> = 2_000_000_i64.into_deserializer();
        assert_eq!(SampleRateSps::deserialize(rate).unwrap().sps(), 2_000_000);

        let negative: I64Deserializer<Error> = (-1_i64).into_deserializer();
        assert!(
            FrequencyHz::deserialize(negative).is_err(),
            "negative integers must not wrap into a frequency"
        );
    }

    #[test]
    fn reads_scalars_and_ranges_from_binary_formats() {
        let frequency = FrequencyHz::deserialize(BinaryFormat::u64s(&[450_000_000])).unwrap();
        assert_eq!(frequency.hz(), 450_000_000);

        let bandwidth = Hertz::deserialize(BinaryFormat::u64s(&[12_500])).unwrap();
        assert_eq!(bandwidth.hz(), 12_500);

        // 0.1.0 wrote sample rates with serialize_u32; the binary width is part of the format.
        let rate = SampleRateSps::deserialize(BinaryFormat(vec![Word::U32(2_000_000)])).unwrap();
        assert_eq!(rate.sps(), 2_000_000);
        assert!(
            SampleRateSps::deserialize(BinaryFormat::u64s(&[2_000_000])).is_err(),
            "sample rates must read a u32 in binary formats"
        );

        let range =
            FrequencyRange::deserialize(BinaryFormat::u64s(&[1_000_000, 2_000_000])).unwrap();
        assert_eq!(
            (range.lower().hz(), range.upper().hz()),
            (1_000_000, 2_000_000)
        );

        assert!(
            FrequencyRange::deserialize(BinaryFormat::u64s(&[2_000_000, 1_000_000])).is_err(),
            "binary input must still enforce lower < upper"
        );
    }

    /// Stand-in for a non-self-describing binary format such as bincode: it is
    /// not human-readable, rejects `deserialize_any`, yields structs as
    /// sequences, and rejects reading an integer at the wrong width.
    struct BinaryFormat(Vec<Word>);

    /// One fixed-width integer as a binary format would encode it.
    #[derive(Clone, Copy)]
    enum Word {
        /// A word readable only by `deserialize_u32`.
        U32(u32),

        /// A word readable only by `deserialize_u64`.
        U64(u64),
    }

    impl BinaryFormat {
        /// Input made only of `u64` words.
        fn u64s(values: &[u64]) -> Self {
            Self(values.iter().copied().map(Word::U64).collect())
        }
    }

    impl<'de> Deserializer<'de> for BinaryFormat {
        type Error = Error;

        fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Error> {
            Err(de::Error::custom(
                "binary formats do not support deserialize_any",
            ))
        }

        fn deserialize_u64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
            match self.0[0] {
                Word::U64(value) => visitor.visit_u64(value),
                Word::U32(_) => Err(Error::custom("expected a u64 word, found u32")),
            }
        }

        fn deserialize_u32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
            match self.0[0] {
                Word::U32(value) => visitor.visit_u32(value),
                Word::U64(_) => Err(Error::custom("expected a u32 word, found u64")),
            }
        }

        fn deserialize_struct<V: Visitor<'de>>(
            self,
            _: &'static str,
            _: &'static [&'static str],
            visitor: V,
        ) -> Result<V::Value, Error> {
            let fields = self.0.into_iter().map(|word| BinaryFormat(vec![word]));
            visitor.visit_seq(SeqDeserializer::new(fields))
        }

        fn is_human_readable(&self) -> bool {
            false
        }

        forward_to_deserialize_any! {
            bool i8 i16 i32 i64 i128 u8 u16 u128 f32 f64 char str string bytes byte_buf option
            unit unit_struct newtype_struct seq tuple tuple_struct map enum identifier ignored_any
        }
    }

    impl IntoDeserializer<'_, Error> for BinaryFormat {
        type Deserializer = Self;

        fn into_deserializer(self) -> Self {
            self
        }
    }
}

#[cfg(feature = "codec")]
mod codec {
    use wire::json;

    use super::{
        FrequencyHz, FrequencyRange, FrequencyRanges, Hertz, ParseUnitError, SampleRateSps,
        ScanTarget,
    };

    #[test]
    fn registered_scalar_cases_match_the_json_codecs() {
        fn check<T: wire::JsonParser>() {
            let parser = T::PARSER;
            let cases = (parser.freeze)().unwrap();
            let mut number = false;
            let mut string = false;
            for case in cases {
                match case {
                    wire::Case::Accept(input, expected) => {
                        number |= matches!(input, wire::Input::Number(_));
                        string |= matches!(input, wire::Input::String(_));
                        (parser.verify)(input, Some(&expected)).unwrap();
                    }
                    wire::Case::Reject(input) => (parser.verify)(input, None).unwrap(),
                    wire::Case::Canonical(input, output) => {
                        (parser.canonical)(input, output).unwrap();
                    }
                }
            }
            assert!(
                number && string,
                "missing input form for {}",
                std::any::type_name::<T>()
            );
        }

        check::<Hertz>();
        check::<FrequencyHz>();
        check::<SampleRateSps>();
    }

    #[test]
    fn targets_write_one_key_for_compact_and_structured_input() {
        let single = r#"{"static_frequency":450000000}"#;
        let ranges = r#"{"ranges":[{"lower":1,"upper":2},{"lower":3,"upper":4}]}"#;
        for (input, expected) in [
            (r#""450m""#, single),
            (
                r#"{"extra":[true],"static_frequency":"450m","note":null}"#,
                single,
            ),
            (r#""1-2;3-4""#, ranges),
            (r#"{"ranges":["1-2",{"lower":3,"upper":4}]}"#, ranges),
        ] {
            let target = json::decode::<ScanTarget>(input.as_bytes()).unwrap();
            let output = json::encode(&target).unwrap();
            assert_eq!(output, expected.as_bytes());
            assert_eq!(json::decode::<ScanTarget>(&output).unwrap(), target);
            #[cfg(feature = "serde")]
            {
                assert_eq!(serde_json::from_str::<ScanTarget>(input).unwrap(), target);
                assert_eq!(serde_json::to_vec(&target).unwrap(), output);
            }
        }
    }

    #[test]
    fn targets_reject_missing_ambiguous_and_invalid_payloads() {
        for input in [
            "450000000",
            "{}",
            r#"{"extra":1}"#,
            r#"{"ranges":null}"#,
            r#"{"static_frequency":7,"ranges":["1-2"]}"#,
            r#"{"ranges":["1-2"],"static_frequency":7}"#,
            r#"{"static_frequency":null,"ranges":["1-2"]}"#,
            r#"{"static_frequency":7,"ranges":null}"#,
            r#"{"static_frequency":"bad","ranges":["1-2"]}"#,
            r#"{"static_frequency":7,"static_frequency":8}"#,
            r#"{"static_frequency":7,"extra":{"x":1,"x":2}}"#,
        ] {
            assert!(
                json::decode::<ScanTarget>(input.as_bytes()).is_err(),
                "{input}"
            );
        }
        let err = json::decode::<ScanTarget>(br#"{"ranges":[]}"#).unwrap_err();
        assert_eq!(err.offset, 10);
        assert_eq!(
            err.cause::<ParseUnitError>(),
            Some(&ParseUnitError::EmptyRanges)
        );
    }

    #[test]
    fn mixed_ranges_write_integer_endpoints_in_input_order() {
        let input = br#"["3m-4m",{"upper":2000000,"extra":[true],"lower":"1 MHz"}]"#;
        let ranges = json::decode::<FrequencyRanges>(input).unwrap();
        let output = json::encode(&ranges).unwrap();
        assert_eq!(
            output,
            br#"[{"lower":3000000,"upper":4000000},{"lower":1000000,"upper":2000000}]"#
        );
        assert_eq!(json::decode::<FrequencyRanges>(&output).unwrap(), ranges);
        #[cfg(feature = "serde")]
        {
            assert_eq!(
                serde_json::from_slice::<FrequencyRanges>(input).unwrap(),
                ranges
            );
            assert_eq!(serde_json::to_vec(&ranges).unwrap(), output);
        }
    }

    #[test]
    fn range_requires_a_string_or_two_named_endpoints() {
        for input in [
            "[1,2]",
            "null",
            r#""2m-1m""#,
            r#"{"lower":1}"#,
            r#"{"upper":2}"#,
            r#"{"lower":null,"upper":2}"#,
            r#"{"lower":1,"upper":1}"#,
            r#"{"lower":1,"lower":2,"upper":3}"#,
            r#"{"lower":1,"upper":"#,
        ] {
            assert!(
                json::decode::<FrequencyRange>(input.as_bytes()).is_err(),
                "{input}"
            );
            #[cfg(feature = "serde")]
            assert!(
                serde_json::from_str::<FrequencyRange>(input).is_err(),
                "{input}"
            );
        }
        assert!(
            json::decode::<FrequencyRange>(br#"{"lower":1,"upper":2,"extra":{"x":1,"x":2}}"#)
                .is_err()
        );
    }

    #[test]
    fn range_constructor_errors_retain_their_token_offsets() {
        let empty = json::decode::<FrequencyRanges>(b" []").unwrap_err();
        assert_eq!(empty.offset, 1);
        assert_eq!(
            empty.cause::<ParseUnitError>(),
            Some(&ParseUnitError::EmptyRanges)
        );
        let invalid =
            json::decode::<FrequencyRanges>(br#"["1-2", {"lower":4,"upper":3}]"#).unwrap_err();
        assert_eq!(invalid.offset, 8);
        assert_eq!(
            invalid.cause::<ParseUnitError>(),
            Some(&ParseUnitError::InvalidRange { lower: 4, upper: 3 })
        );
    }

    #[test]
    fn frequencies_use_the_full_u64_range() {
        for (input, hz) in [
            ("0", 0),
            (r#""450.5 MHz""#, 450_500_000),
            ("4294967296", 4_294_967_296),
            ("18446744073709551615", u64::MAX),
        ] {
            let value = json::decode::<FrequencyHz>(input.as_bytes()).unwrap();
            assert_eq!(value, FrequencyHz::new(hz));
            let output = json::encode(&value).unwrap();
            assert_eq!(output, hz.to_string().as_bytes());
            #[cfg(feature = "serde")]
            {
                assert_eq!(serde_json::from_str::<FrequencyHz>(input).unwrap(), value);
                assert_eq!(serde_json::to_vec(&value).unwrap(), output);
            }
        }
        for input in ["18446744073709551616", r#""2 MS/s""#, r#""0.1hz""#, "-1"] {
            assert!(
                json::decode::<FrequencyHz>(input.as_bytes()).is_err(),
                "{input}"
            );
            #[cfg(feature = "serde")]
            assert!(
                serde_json::from_str::<FrequencyHz>(input).is_err(),
                "{input}"
            );
        }
    }

    #[test]
    fn sample_rates_check_both_input_forms_against_u32() {
        for (input, sps) in [
            ("0", 0),
            (r#""2 MS/s""#, 2_000_000),
            (r#""2 MHz""#, 2_000_000),
            ("4294967295", u32::MAX),
            (r#""4294967295 S/s""#, u32::MAX),
        ] {
            let value = json::decode::<SampleRateSps>(input.as_bytes()).unwrap();
            assert_eq!(value, SampleRateSps::new(sps));
            let output = json::encode(&value).unwrap();
            assert_eq!(output, sps.to_string().as_bytes());
            #[cfg(feature = "serde")]
            {
                assert_eq!(serde_json::from_str::<SampleRateSps>(input).unwrap(), value);
                assert_eq!(serde_json::to_vec(&value).unwrap(), output);
            }
        }
        for input in [
            "4294967296",
            r#""4294967296 S/s""#,
            r#""2 rpm""#,
            r#""0.1 S/s""#,
            "-1",
        ] {
            assert!(
                json::decode::<SampleRateSps>(input.as_bytes()).is_err(),
                "{input}"
            );
            #[cfg(feature = "serde")]
            assert!(
                serde_json::from_str::<SampleRateSps>(input).is_err(),
                "{input}"
            );
        }
        let error = json::decode::<SampleRateSps>(br#""4294967296 S/s""#).unwrap_err();
        assert!(matches!(
            error.cause::<ParseUnitError>(),
            Some(ParseUnitError::OutOfRange { .. })
        ));
    }

    #[test]
    fn hertz_reads_numbers_and_units_and_writes_whole_hertz() {
        for (input, hz) in [
            ("0", 0),
            ("12500", 12_500),
            (r#" "12.5khz" "#, 12_500),
            (r#""12.5\u006bhz""#, 12_500),
            ("18446744073709551615", u64::MAX),
        ] {
            let value = json::decode::<Hertz>(input.as_bytes()).unwrap();
            assert_eq!(value, Hertz::new(hz));
            let output = json::encode(&value).unwrap();
            assert_eq!(output, hz.to_string().as_bytes());

            #[cfg(feature = "serde")]
            {
                assert_eq!(serde_json::from_str::<Hertz>(input).unwrap(), value);
                assert_eq!(serde_json::to_vec(&value).unwrap(), output);
            }
        }
    }

    #[test]
    fn hertz_rejects_invalid_json_and_unrepresentable_quantities() {
        for input in [
            "",
            "\"",
            "-1",
            "1.5",
            "null",
            "true",
            "[]",
            "1 2",
            "18446744073709551616",
            r#""1msps""#,
            r#""0.1hz""#,
            r#""12\q""#,
        ] {
            assert!(json::decode::<Hertz>(input.as_bytes()).is_err(), "{input}");
            #[cfg(feature = "serde")]
            assert!(serde_json::from_str::<Hertz>(input).is_err(), "{input}");
        }
    }

    #[test]
    fn nested_unit_error_identifies_the_original_token() {
        let error = json::decode::<Vec<Hertz>>(br#"[1, "0.1hz"]"#).unwrap_err();
        assert_eq!(error.offset, 4);
        assert!(matches!(
            error.cause::<ParseUnitError>(),
            Some(ParseUnitError::NonInteger(_))
        ));
    }
}
