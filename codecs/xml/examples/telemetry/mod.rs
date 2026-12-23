//! A small telemetry service carried in SOAP 1.2. The service namespace is illustrative.
use xml::{Case, Nullable, QName, xml};

pub(crate) const SOAP: &str = "http://www.w3.org/2003/05/soap-envelope";
pub(crate) const SERVICE: &str = "urn:example:telemetry:v1";
pub(crate) const REPORT: &[u8] = include_bytes!("report.xml");
pub(crate) const FAULT: &[u8] = include_bytes!("fault.xml");

#[xml(ns=SOAP,rename_all=Case::Pascal)]
#[derive(Debug, PartialEq)]
pub(crate) struct Envelope {
    #[xml(wrapped)]
    pub(crate) body: Reply,
}

#[xml(ns=SERVICE,rename_all=Case::Pascal)]
#[derive(Debug, PartialEq)]
pub(crate) enum Reply {
    Report {
        #[xml(attribute)]
        sequence: u64,
        reading: Vec<Reading>,
    },
    #[xml(ns=SOAP)]
    Fault {
        #[xml(ns=SOAP)]
        code: Code,
        #[xml(ns=SOAP)]
        reason: Reason,
    },
}

#[xml(xsi_type,ns=SERVICE,rename_all=Case::Pascal)]
#[derive(Debug, PartialEq)]
pub(crate) enum Reading {
    Temperature {
        #[xml(attribute)]
        sensor: String,
        milli_celsius: i32,
        calibration: Option<Nullable<String>>,
    },
    Spectrum {
        #[xml(attribute)]
        sensor: String,
        #[xml(list)]
        bins: Vec<i16>,
        #[xml(base64)]
        samples: Vec<u8>,
    },
    // Keep the selector. Capture the original envelope to forward unknown content.
    #[xml(other)]
    Vendor(QName),
}

#[xml(ns=SOAP,rename_all=Case::Pascal)]
#[derive(Debug, PartialEq)]
pub(crate) struct Code {
    pub(crate) value: QName,
    pub(crate) subcode: Option<Subcode>,
}

#[xml(ns=SOAP,rename_all=Case::Pascal)]
#[derive(Debug, PartialEq)]
pub(crate) struct Subcode {
    pub(crate) value: QName,
}

#[xml(ns=SOAP,rename_all=Case::Pascal)]
#[derive(Debug, PartialEq)]
pub(crate) struct Reason {
    pub(crate) text: Vec<Translation>,
}

#[xml]
#[derive(Debug, PartialEq)]
pub(crate) struct Translation {
    #[xml(attribute, ns = "http://www.w3.org/XML/1998/namespace")]
    pub(crate) lang: String,
    #[xml(text)]
    pub(crate) message: String,
}
