use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use rcgen::{
    BasicConstraints, CertificateParams, CertifiedIssuer, CustomExtension, DistinguishedName,
    DnType, IsCa, KeyPair, RsaKeySize, SigningKey as _,
};
use rustls::client::danger::HandshakeSignatureValid;
use rustls::crypto::{CryptoProvider, aws_lc_rs};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::sign::{CertifiedKey, SingleCertAndKey};
use rustls::{
    ClientConfig, ClientConnection, DigitallySignedStruct, DistinguishedName as Subject, Error,
    ServerConfig, ServerConnection, SignatureScheme, SupportedProtocolVersion,
};
use x509_parser::prelude::parse_x509_certificate;

use super::super::tls;

const V1: &[u8] = &[];
const V1_WRITTEN_OUT: &[u8] = &[0xa0, 3, 2, 1, 0];
const V2: &[u8] = &[0xa0, 3, 2, 1, 1];
const V4: &[u8] = &[0xa0, 3, 2, 1, 3];

fn element(der: &[u8]) -> (&[u8], &[u8], &[u8]) {
    let (header, len) = match der[1] {
        short @ 0..=0x7f => (2, usize::from(short)),
        0x81 => (3, usize::from(der[2])),
        0x82 => (4, usize::from(u16::from_be_bytes([der[2], der[3]]))),
        other => panic!("length byte {other:#x}"),
    };
    let (whole, rest) = der.split_at(header + len);
    (whole, &whole[header..], rest)
}

fn tagged(tag: u8, content: &[u8]) -> Vec<u8> {
    let [high, low] = u16::try_from(content.len()).unwrap().to_be_bytes();
    let mut out = match (high, low) {
        (0, 0..=0x7f) => vec![tag, low],
        (0, _) => vec![tag, 0x81, low],
        _ => vec![tag, 0x82, high, low],
    };
    out.extend_from_slice(content);
    out
}

struct Leaf {
    version: Vec<u8>,
    serial: Vec<u8>,
    inner_algorithm: Vec<u8>,
    issuer: Vec<u8>,
    validity: Vec<u8>,
    subject: Vec<u8>,
    spki: Vec<u8>,
    outer_algorithm: Vec<u8>,
}

impl Leaf {
    fn of(v3: &[u8], version: &[u8]) -> Leaf {
        let (_, certificate, _) = element(v3);
        let (_, mut fields, after_tbs) = element(certificate);
        let mut next = || loop {
            let (field, _, rest) = element(fields);
            fields = rest;
            if field[0] != 0xa0 {
                return field.to_vec();
            }
        };
        Leaf {
            version: version.to_vec(),
            serial: next(),
            inner_algorithm: next(),
            issuer: next(),
            validity: next(),
            subject: next(),
            spki: next(),
            outer_algorithm: element(after_tbs).0.to_vec(),
        }
    }

    fn signed(&self, signer: &KeyPair) -> Vec<u8> {
        let tbs = [
            &self.version[..],
            &self.serial,
            &self.inner_algorithm,
            &self.issuer,
            &self.validity,
            &self.subject,
            &self.spki,
        ]
        .concat();
        let tbs = tagged(0x30, &tbs);
        let mut signature = vec![0];
        signature.extend(signer.sign(&tbs).unwrap());
        tagged(
            0x30,
            &[
                tbs.as_slice(),
                &self.outer_algorithm,
                &tagged(0x03, &signature),
            ]
            .concat(),
        )
    }
}

/// `v3` with its version field replaced by `version` and its extensions dropped, signed again.
fn reissued(v3: &[u8], version: &[u8], signer: &KeyPair) -> Vec<u8> {
    Leaf::of(v3, version).signed(signer)
}

fn pem(der: &[u8]) -> String {
    format!(
        "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
        STANDARD.encode(der)
    )
}

fn params(name: &str) -> CertificateParams {
    let mut params = CertificateParams::new(Vec::new()).unwrap();
    params.distinguished_name = DistinguishedName::new();
    params.distinguished_name.push(DnType::CommonName, name);
    params
}

fn client_v3(key: &KeyPair) -> Vec<u8> {
    params("client").self_signed(key).unwrap().der().to_vec()
}

fn ecdsa() -> KeyPair {
    KeyPair::generate().unwrap()
}

fn rsa() -> KeyPair {
    KeyPair::generate_rsa_for(&rcgen::PKCS_RSA_SHA256, RsaKeySize::_2048).unwrap()
}

fn provider() -> Arc<CryptoProvider> {
    Arc::new(aws_lc_rs::default_provider())
}

struct Server {
    ca: CertifiedIssuer<'static, KeyPair>,
    leaf: Vec<u8>,
    key: KeyPair,
}

impl Server {
    fn new() -> Server {
        let mut ca = params("ca");
        ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca = CertifiedIssuer::self_signed(ca, ecdsa()).unwrap();
        let key = ecdsa();
        let leaf = params("server")
            .signed_by(&key, &ca)
            .unwrap()
            .der()
            .to_vec();
        Server { ca, leaf, key }
    }

    fn config(
        &self,
        version: &'static SupportedProtocolVersion,
        client: Option<Vec<u8>>,
    ) -> Arc<ServerConfig> {
        let builder = ServerConfig::builder_with_provider(provider())
            .with_protocol_versions(&[version])
            .unwrap();
        let builder = match client {
            Some(expected) => builder.with_client_cert_verifier(Arc::new(Pinned {
                expected,
                provider: provider(),
            })),
            None => builder.with_no_client_auth(),
        };
        let key = PrivateKeyDer::try_from(self.key.serialize_der()).unwrap();
        let certified = CertifiedKey::new(
            vec![self.leaf.clone().into()],
            provider().key_provider.load_private_key(key).unwrap(),
        );
        Arc::new(builder.with_cert_resolver(Arc::new(SingleCertAndKey::from(certified))))
    }
}

/// Requires one exact client certificate and a CertificateVerify made with its key. rustls's
/// own verifiers read the certificate with webpki, so none of them can serve a v1 client.
#[derive(Debug)]
struct Pinned {
    expected: Vec<u8>,
    provider: Arc<CryptoProvider>,
}

impl Pinned {
    fn verify(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        let (_, parsed) = parse_x509_certificate(cert).unwrap();
        let key = &parsed.tbs_certificate.subject_pki.subject_public_key.data;
        let algorithms = self.provider.signature_verification_algorithms;
        let (_, candidates) = algorithms
            .mapping
            .iter()
            .find(|(scheme, _)| *scheme == dss.scheme)
            .unwrap();
        candidates
            .iter()
            .any(|alg| alg.verify_signature(key, message, dss.signature()).is_ok())
            .then(HandshakeSignatureValid::assertion)
            .ok_or(Error::General("bad CertificateVerify".into()))
    }
}

impl ClientCertVerifier for Pinned {
    fn root_hint_subjects(&self) -> &[Subject] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        if end_entity.as_ref() == self.expected {
            Ok(ClientCertVerified::assertion())
        } else {
            Err(Error::General("another client certificate".into()))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.verify(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.verify(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

fn handshake(client: Arc<ClientConfig>, server: Arc<ServerConfig>) -> Result<(), Error> {
    let name = ServerName::try_from("server.test").unwrap();
    let mut client = ClientConnection::new(client, name)?;
    let mut server = ServerConnection::new(server)?;
    while client.is_handshaking() || server.is_handshaking() {
        let mut moved = false;
        let mut flight = Vec::new();
        while client.wants_write() {
            client.write_tls(&mut flight).unwrap();
        }
        let mut unread = flight.as_slice();
        while !unread.is_empty() {
            moved = true;
            server.read_tls(&mut unread).unwrap();
            server.process_new_packets()?;
        }
        let mut flight = Vec::new();
        while server.wants_write() {
            server.write_tls(&mut flight).unwrap();
        }
        let mut unread = flight.as_slice();
        while !unread.is_empty() {
            moved = true;
            client.read_tls(&mut unread).unwrap();
            client.process_new_packets()?;
        }
        assert!(moved, "the handshake stalled");
    }
    Ok(())
}

fn refusal(cert: &[u8], key: &KeyPair) -> String {
    let server = Server::new();
    tls::config(&server.ca.pem(), &pem(cert), &key.serialize_pem())
        .expect_err("the client certificate was accepted")
        .to_string()
}

#[test]
fn older_client_certificates_authenticate_over_tls_12_and_13() {
    let server = Server::new();
    for key in [ecdsa(), rsa()] {
        let v3 = client_v3(&key);
        for version in [V1, V1_WRITTEN_OUT, V2] {
            let cert = reissued(&v3, version, &key);
            let client = tls::config(&server.ca.pem(), &pem(&cert), &key.serialize_pem()).unwrap();
            for protocol in [&rustls::version::TLS12, &rustls::version::TLS13] {
                let peer = server.config(protocol, Some(cert.clone()));
                handshake(client.clone(), peer).unwrap();
            }
        }
    }
}

#[test]
fn an_older_client_certificate_needs_its_own_key() {
    let key = ecdsa();
    let v3 = client_v3(&key);
    for version in [V1, V2] {
        let cert = reissued(&v3, version, &key);
        for other in [ecdsa(), rsa()] {
            let error = refusal(&cert, &other);
            assert!(error.contains("KeyMismatch"), "{error}");
        }
    }
}

fn with_appended(der: &[u8], extra: &[u8]) -> Vec<u8> {
    let (_, content, _) = element(der);
    tagged(der[0], &[content, extra].concat())
}

#[test]
fn a_malformed_older_client_certificate_is_refused() {
    let key = ecdsa();
    let v3 = client_v3(&key);
    let v1 = reissued(&v3, V1, &key);
    let trailing = [v1.as_slice(), &[0, 0]].concat();
    for cert in [&v1[..v1.len() - 20], trailing.as_slice(), b"not DER"] {
        let error = refusal(cert, &key);
        assert!(error.contains("client certificate/key"), "{error}");
    }

    let null = [5, 0];
    let ecdsa_sha384 = tagged(0x30, &tagged(6, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 4, 3, 3]));
    type Damage<'a> = (&'a str, &'a dyn Fn(&mut Leaf));
    let damages: [Damage<'_>; 7] = [
        ("inner algorithm", &|leaf| {
            leaf.inner_algorithm = ecdsa_sha384.clone()
        }),
        ("outer algorithm", &|leaf| {
            leaf.outer_algorithm = ecdsa_sha384.clone()
        }),
        ("outer algorithm parameters", &|leaf| {
            leaf.outer_algorithm = with_appended(&leaf.outer_algorithm, &null)
        }),
        ("after the issuer's last RDN", &|leaf| {
            leaf.issuer = with_appended(&leaf.issuer, &null)
        }),
        ("after the subject's last RDN", &|leaf| {
            leaf.subject = with_appended(&leaf.subject, &null)
        }),
        ("after an RDN's last attribute", &|leaf| {
            let (_, rdns, _) = element(&leaf.subject);
            leaf.subject = tagged(0x30, &with_appended(rdns, &null))
        }),
        ("after the version number", &|leaf| {
            if !leaf.version.is_empty() {
                leaf.version = with_appended(&leaf.version, &null)
            }
        }),
    ];
    for version in [V1, V1_WRITTEN_OUT, V2] {
        let intact = reissued(&v3, version, &key);
        tls::config(&Server::new().ca.pem(), &pem(&intact), &key.serialize_pem()).unwrap();
        for (what, damage) in &damages {
            if version.is_empty() && *what == "after the version number" {
                continue;
            }
            let mut leaf = Leaf::of(&v3, version);
            damage(&mut leaf);
            let server = Server::new();
            let loaded = tls::config(
                &server.ca.pem(),
                &pem(&leaf.signed(&key)),
                &key.serialize_pem(),
            );
            let error = match loaded {
                Ok(_) => panic!("accepted: {what}, version {version:x?}"),
                Err(error) => error.to_string(),
            };
            assert!(error.contains("client certificate/key"), "{what}: {error}");
        }
    }
}

#[test]
fn an_older_client_certificate_keeps_a_zero_or_negative_serial() {
    let server = Server::new();
    let key = ecdsa();
    let v3 = client_v3(&key);
    for version in [V1, V1_WRITTEN_OUT, V2] {
        for serial in [0x00, 0xff] {
            let mut leaf = Leaf::of(&v3, version);
            leaf.serial = tagged(2, &[serial]);
            let cert = pem(&leaf.signed(&key));
            tls::config(&server.ca.pem(), &cert, &key.serialize_pem()).unwrap();
        }
    }
}

#[test]
fn only_v1_and_v2_are_read_without_webpki() {
    let key = ecdsa();
    let mut critical = params("client");
    let mut extension = CustomExtension::from_oid_content(&[1, 2, 3, 4], vec![5, 0]);
    extension.set_criticality(true);
    critical.custom_extensions.push(extension);
    let critical = critical.self_signed(&key).unwrap().der().to_vec();
    for cert in [reissued(&client_v3(&key), V4, &key), critical] {
        let webpki = CertifiedKey::from_der(
            vec![cert.clone().into()],
            PrivateKeyDer::try_from(key.serialize_der()).unwrap(),
            &provider(),
        )
        .unwrap_err();
        assert_eq!(
            refusal(&cert, &key),
            format!("openvpn client certificate/key: {webpki}")
        );
    }
}

#[test]
fn a_client_certificate_without_its_key_is_refused() {
    let server = Server::new();
    let cert = pem(&client_v3(&ecdsa()));
    let error = tls::config(&server.ca.pem(), &cert, "").unwrap_err();
    assert!(error.to_string().contains("client key"), "{error}");
}

#[test]
fn a_v1_server_certificate_is_refused() {
    let mut server = Server::new();
    let client = tls::config(&server.ca.pem(), "", "").unwrap();
    let tls13 = &rustls::version::TLS13;
    handshake(client.clone(), server.config(tls13, None)).unwrap();
    server.leaf = reissued(&server.leaf, V1, server.ca.key());
    let error = handshake(client, server.config(tls13, None)).unwrap_err();
    assert!(
        format!("{error:?}").contains("UnsupportedCertVersion"),
        "{error:?}"
    );
}
