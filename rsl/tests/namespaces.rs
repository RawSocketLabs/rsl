//! Smoke test: the owned-library namespaces resolve for the feature slice CI builds.
//! Not exhaustive — it proves the re-export paths exist and unify, not the crates' behavior.

/// The derive names `rsl_ebpf`, which a facade user supplies with an alias.
#[cfg(feature = "ebpf")]
mod facade_event {
    use rsl::ebpf as rsl_ebpf;
    use rsl_ebpf::Plain;

    #[derive(Clone, Copy, Debug, PartialEq, Plain)]
    #[repr(C)]
    struct Event {
        thread: u32,
        phase: u32,
    }

    #[test]
    fn facade_users_can_derive_plain() {
        let bytes: Vec<u8> = [7u32, 1]
            .iter()
            .flat_map(|word| word.to_ne_bytes())
            .collect();
        let event = Event {
            thread: 7,
            phase: 1,
        };
        assert_eq!(Event::decode(&bytes).ok(), Some(event));
        assert!(Event::decode(&bytes[1..]).is_err());
    }
}

#[test]
fn owned_paths_resolve() {
    #[cfg(feature = "ebpf")]
    fn _ebpf() {
        let _ = core::any::type_name::<rsl::ebpf::ring::Reservation>();
        let _ = rsl::ebpf::btf::Btf::parse;
    }

    #[cfg(feature = "ebpf-build")]
    fn _ebpf_build() {
        let _ = rsl::ebpf::build::kernel::<&str>;
    }

    #[cfg(feature = "ebpf-linux")]
    fn _ebpf_linux() {
        let _ = core::any::type_name::<rsl::ebpf::ring::Reader>();
    }

    #[cfg(feature = "ebpf-elf")]
    fn _ebpf_elf() {
        let _ = core::any::type_name::<rsl::ebpf::image::Image<'_>>();
        let _ = rsl::ebpf::probe::Executable::parse;
    }
    #[cfg(feature = "ebpf-bindings")]
    fn _ebpf_bindings() {
        let _ = rsl::ebpf::bindings::Generator::default();
    }

    #[cfg(feature = "ebpf-loader")]
    fn _ebpf_loader() {
        let _ = core::any::type_name::<rsl::ebpf::loader::Object>();
        let _ = core::any::type_name::<rsl::ebpf::program::Link>();
        let _ = rsl::ebpf::program::ProbeFile::current;
    }

    // owned: codec is bnb
    #[cfg(feature = "codec")]
    fn _codec_is_bnb() {
        let _ = core::any::type_name::<rsl::codec::BitError>();
    }

    #[cfg(feature = "crypto")]
    fn _crypto() {
        let _ = core::any::type_name::<rsl::crypto::SecretBytes<32>>();
        let _ = core::any::type_name::<rsl::crypto::digest::sha2::sha256::Sha256>();
        let _ = core::any::type_name::<rsl::crypto::digest::sha2::sha512::Sha512>();
        let _ = core::any::type_name::<rsl::crypto::mac::hmac::sha256::HmacSha256>();
        let _ = core::any::type_name::<rsl::crypto::kdf::hkdf::sha256::HkdfSha256Prk>();
        let _ = core::any::type_name::<rsl::crypto::cipher::aes::aes128::Aes128>();
        let _ = core::any::type_name::<rsl::crypto::aead::gcm::Aes128Gcm>();
        let _ = core::any::type_name::<rsl::crypto::agreement::x25519::X25519>();
        let _ = core::any::type_name::<rsl::crypto::signature::ed25519::Ed25519SigningKey>();
        let _ = rsl::crypto::signature::ed25519::SECURITY_STATUS;
    }

    #[cfg(feature = "legacy-crypto")]
    fn _legacy_crypto_is_explicit() {
        let _ = rsl::crypto_legacy::PACKAGE_SECURITY_FLOOR;
        let _ = core::any::type_name::<rsl::crypto_legacy::rsa::RsaPublicKey>();
        let _ = rsl::crypto_legacy::rsa::pkcs1v15::RSAES_SECURITY_STATUS;
    }

    #[cfg(feature = "compression")]
    fn _compression() {
        let _ = rsl::compression::Flush::None;
    }

    #[cfg(feature = "error-correction")]
    fn _error_correction() {
        let _ = rsl::error_correction::Correction::Clean;
    }

    // owned: protocol crates live under rsl::proto::*
    #[cfg(feature = "proto-dns")]
    fn _proto_dns() {
        let _ = core::any::type_name::<rsl::proto::dns::Message>();
    }

    // prelude glob compiles
    #[allow(unused_imports)]
    use rsl::prelude::*;
}
