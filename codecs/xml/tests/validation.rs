//! Protocol checks are independent of XML syntax and input representation.
#![cfg(feature = "derive")]
use xml::{Document, EncodeError, Encoder, Fidelity, xml};

#[xml(validate = check)]
struct Batch {
    #[xml(attribute)]
    count: usize,

    item: Vec<String>,
}

fn check(batch: &Batch) -> Result<(), &'static str> {
    if batch.count != batch.item.len() {
        return Err("count mismatch");
    }
    Ok(())
}

#[test]
fn check_again_after_mutation_and_keep_bad_wire_values_inspectable() {
    let wire = br#"<Batch count="2"><item>A &amp; B</item></Batch>"#;
    let mut batch = Batch::decode_exact(wire).unwrap();
    assert_eq!(batch.validate(), Err("count mismatch"));
    assert!(!batch.is_valid());
    assert_eq!(
        batch.to_bytes(),
        Err(EncodeError::Validation("count mismatch"))
    );
    let encoder = Encoder::new().as_specified();
    assert_eq!(encoder.to_vec(&batch).unwrap(), wire);
    batch.count = 1;
    assert!(batch.is_valid());
    assert_eq!(encoder.to_vec(&batch).unwrap(), batch.to_bytes().unwrap());
    batch.item[0].push('\0');
    assert!(encoder.to_vec(&batch).is_err());
    assert!(batch.to_bytes().is_err());
    let mut malformed = wire.to_vec();
    malformed.pop();
    assert!(Document::parse(&malformed).is_err());
    assert!(Batch::decode_exact(&malformed).is_err());
}

#[test]
fn nested_errors_roll_back_buffers_and_survive_preserved_capture() {
    #[xml(fidelity = Fidelity::Preserved)]
    struct Envelope {
        #[xml(element)]
        batch: Batch,
    }
    let wire = br#"<Envelope><Batch count="1"/></Envelope>"#;
    let captured = Envelope::capture_exact(wire).unwrap();
    let mut buffer = b"existing".to_vec();
    let err = EncodeError::Validation("count mismatch");
    assert_eq!(captured.encode_into(&mut buffer), Err(err));
    assert_eq!(buffer, b"existing");
    let encoder = Encoder::new().as_specified();
    assert_eq!(encoder.to_vec(&captured).unwrap(), wire);
    let value = captured.into_inner();
    assert_eq!(value.to_bytes(), Err(err));
    assert_eq!(encoder.to_vec(&value).unwrap(), wire);
    let mut slice = [42; 100];
    assert_eq!(value.encode_slice(&mut slice), Err(err));
    assert_eq!(slice, [42; 100]);
}

#[test]
fn flattened_validation_cannot_be_skipped_by_a_parent() {
    #[xml]
    struct Header {
        #[xml(flatten)]
        batch: Batch,
    }
    let wire = br#"<Header count="3"/>"#;
    let header = Header::decode_exact(wire).unwrap();
    assert_eq!(
        header.to_bytes(),
        Err(EncodeError::Validation("count mismatch"))
    );
    assert_eq!(Encoder::new().as_specified().to_vec(&header).unwrap(), wire);
}

#[xml(text, validate = Self::check)]
enum Mode {
    Live,
    Reserved,
}

impl Mode {
    fn check(&self) -> Result<(), &'static str> {
        match self {
            Self::Live => Ok(()),
            Self::Reserved => Err("reserved mode"),
        }
    }
}

#[test]
fn scalar_validation_applies_to_attributes_and_lists() {
    #[xml]
    struct Device {
        #[xml(attribute)]
        mode: Mode,

        #[xml(list)]
        options: Vec<Mode>,
    }
    for wire in [
        r#"<Device mode="Reserved"><options>Live</options></Device>"#,
        r#"<Device mode="Live"><options>Live Reserved</options></Device>"#,
    ] {
        let value = Device::decode_exact(wire.as_bytes()).unwrap();
        assert_eq!(
            value.to_bytes(),
            Err(EncodeError::Validation("reserved mode"))
        );
        assert_eq!(Encoder::new().as_specified().to_xml(&value).unwrap(), wire);
    }
    assert_eq!(
        Mode::Reserved.to_bytes(),
        Err(EncodeError::Validation("reserved mode"))
    );
}

#[test]
fn preserved_scalars_check_before_reusing_the_original_spelling() {
    #[xml]
    struct Record<'a> {
        mode: xml::Preserved<'a, Mode>,
    }
    let wire = b"<Record><mode>Res&#101;rved</mode></Record>";
    let record = Record::decode_exact(wire).unwrap();
    assert_eq!(
        record.to_bytes(),
        Err(EncodeError::Validation("reserved mode"))
    );
    assert_eq!(Encoder::new().as_specified().to_vec(&record).unwrap(), wire);
}

#[test]
fn exact_is_an_archive_and_typed_reencoding_rechecks() {
    let wire = b"<Batch count='2'/>";
    let archive = Batch::decoder()
        .fidelity(Fidelity::Exact)
        .capture_exact(wire)
        .unwrap();
    assert!(!archive.is_valid());
    assert_eq!(archive.to_bytes().unwrap(), wire);
    assert_eq!(
        Encoder::new().as_specified().to_vec(&archive).unwrap(),
        wire
    );
    assert!(
        Encoder::new()
            .as_specified()
            .indent(2)
            .to_vec(&archive)
            .is_err()
    );
    assert_eq!(
        archive.into_inner().to_bytes(),
        Err(EncodeError::Validation("count mismatch"))
    );
}

#[test]
fn commands_and_read_only_models_keep_explicit_checks() {
    #[xml(validate = Self::check)]
    enum Command {
        SetChannel(u16),
        Stop,
    }
    impl Command {
        fn check(&self) -> Result<(), &'static str> {
            match self {
                Self::SetChannel(0) => Err("zero channel"),
                _ => Ok(()),
            }
        }
    }
    #[xml(read_only, validate = Self::check)]
    struct Sample(u16);
    impl Sample {
        fn check(&self) -> Result<(), &'static str> {
            if self.0 > 4095 {
                Err("out of range")
            } else {
                Ok(())
            }
        }
    }
    let wire = b"<SetChannel>0</SetChannel>";
    let cmd = Command::decode_exact(wire).unwrap();
    assert_eq!(cmd.to_bytes(), Err(EncodeError::Validation("zero channel")));
    assert_eq!(Encoder::new().as_specified().to_vec(&cmd).unwrap(), wire);
    assert_eq!(Command::Stop.to_xml().unwrap(), "<Stop/>");
    assert!(
        !Sample::decode_exact(b"<Sample>4096</Sample>")
            .unwrap()
            .is_valid()
    );
}
