//! Document/literal interop with the inventory WSDL under codecs/xml/benches/external.
//! Its request and response share the same `DeviceMessage`. The gSOAP 2.8.142
//! generated client emitted the request. .NET 10 `XmlSerializer` then read and
//! emitted the second envelope. Only the final line endings are normalized.
use soap::{Error, Reply};
use xml::{Case, ExtensionPolicy, xml};

const GSOAP: &str = include_str!("data/gsoap-device.xml");
const DOTNET: &str = include_str!("data/dotnet-device.xml");

#[xml(read_only, ns = "urn:example:inventory:v1", rename_all = Case::Pascal, extensions = ExtensionPolicy::Deny)]
#[derive(Debug, PartialEq)]
struct Device {
    #[xml(attribute, name = "id")]
    id: u32,

    model: String,
    serial_number: u32,
    enabled: bool,
}

#[test]
fn generated_client_and_serializer_agree_on_the_complete_device() {
    let expected = Reply::Success(Device {
        id: 37,
        model: "測定器 & Field 📡".into(),
        serial_number: u32::MAX,
        enabled: true,
    });
    for wire in [
        format!("{}\r\n", GSOAP.trim_end()),
        DOTNET.trim_end().to_owned(),
    ] {
        assert_eq!(
            soap::decode::<Device>(wire.as_bytes()).as_ref(),
            Ok(&expected)
        );
        for invalid in [
            wire.replace(" id=\"37\"", ""),
            wire.replace(" id=\"37\"", " d:id=\"37\""),
            wire.replace(" id=\"37\"", " id=\"37\" id=\"38\""),
            wire.replace("4294967295", "4294967296"),
            wire.replace(">true<", ">2<"),
            wire.replace("urn:example:inventory:v1", "urn:example:inventory:v2"),
            wire.replace("</d:Enabled>", "</d:Enabled><d:Enabled>false</d:Enabled>"),
        ] {
            assert!(
                soap::decode::<Device>(invalid.as_bytes()).is_err(),
                "{invalid}"
            );
        }
    }
}

#[test]
fn a_valid_document_can_still_have_the_wrong_operation_or_cardinality() {
    let device = DOTNET
        .split_once("<s:Body>")
        .unwrap()
        .1
        .split_once("</s:Body>")
        .unwrap()
        .0;
    let repeated = DOTNET.replace(device, &device.repeat(2));
    assert_eq!(
        soap::decode::<Device>(repeated.as_bytes()),
        Err(Error::InvalidBody)
    );
    let wrong = DOTNET.replace("d:Device", "d:Inventory");
    assert!(
        matches!(soap::decode::<Device>(wrong.as_bytes()), Err(Error::UnexpectedResponse(name)) if name.name().local == "Inventory")
    );
}
