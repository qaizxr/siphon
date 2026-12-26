use crate::prefs;
use rcgen::{CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair, KeyUsagePurpose};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, DistinguishedName, Error as TlsError,
    OtherError, ServerConfig, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature},
    server::danger::{ClientCertVerified, ClientCertVerifier},
    sign::CertifiedKey,
};
use rustls_pki_types::{
    CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime, pem::PemObject,
};
use sha2::{Digest, Sha256};
use std::{
    fmt, fs,
    path::Path,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tokio::net::TcpStream;
use tokio_rustls::{TlsAcceptor, TlsConnector, client, server};

const IDENTITY_FILE: &str = "lan-identity.pem";
const LAN_SERVER_NAME: &str = "siphon.local";
const PAIR_EXPORTER_LABEL: &[u8] = b"EXPORTER-siphon-lan-pair-v1";
const MAX_CERT_DER_BYTES: usize = 16 * 1024;
const TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) const PIN_MISMATCH_MESSAGE: &str = "Peer certificate does not match the paired device. If this device was reinstalled, forget it in Settings and pair again.";
pub(crate) const LEGACY_PAIR_MESSAGE: &str = "This paired device has no pinned certificate. Forget it in Settings and pair again to enable encrypted transfers.";

#[derive(Debug)]
struct CertPinMismatchError;

impl fmt::Display for CertPinMismatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("peer certificate fingerprint does not match pinned certificate")
    }
}

impl std::error::Error for CertPinMismatchError {}

fn crypto_provider() -> Arc<CryptoProvider> {
    static PROVIDER: OnceLock<Arc<CryptoProvider>> = OnceLock::new();
    PROVIDER
        .get_or_init(|| Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .clone()
}

pub(crate) fn cert_fingerprint_bytes(cert: &CertificateDer<'_>) -> [u8; 32] {
    let digest = Sha256::digest(cert.as_ref());
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

pub(crate) fn encode_fingerprint(bytes: &[u8; 32]) -> String {
    let mut out = String::with_capacity(64);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

pub(crate) fn cert_fingerprint(cert: &CertificateDer<'_>) -> String {
    encode_fingerprint(&cert_fingerprint_bytes(cert))
}

pub(crate) fn parse_fingerprint(hex: &str) -> Result<[u8; 32], String> {
    let hex = hex.trim();
    if hex.len() != 64 || !hex.is_ascii() {
        return Err("Invalid pinned certificate fingerprint".to_string());
    }
    let (chunks, remainder) = hex.as_bytes().as_chunks::<2>();
    if !remainder.is_empty() {
        return Err("Invalid pinned certificate fingerprint".to_string());
    }
    let mut out = [0u8; 32];
    for (idx, chunk) in chunks.iter().enumerate() {
        let hi = decode_hex_nibble(chunk[0])
            .ok_or_else(|| "Invalid pinned certificate fingerprint".to_string())?;
        let lo = decode_hex_nibble(chunk[1])
            .ok_or_else(|| "Invalid pinned certificate fingerprint".to_string())?;
        out[idx] = (hi << 4) | lo;
    }
    Ok(out)
}

fn decode_hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn ct_eq_bytes(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub(crate) fn fingerprints_match(a: &str, b: &str) -> bool {
    match (parse_fingerprint(a), parse_fingerprint(b)) {
        (Ok(left), Ok(right)) => ct_eq_bytes(&left, &right),
        _ => false,
    }
}

#[derive(Debug)]
struct LanServerVerifier {
    provider: Arc<CryptoProvider>,
    expected_fingerprint: Option<[u8; 32]>,
}

impl ServerCertVerifier for LanServerVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        // Siphon peers present a single self-signed device leaf certificate;
        // authentication relies on leaf SHA-256 pinning (when paired) and TLS
        // handshake signature verification rather than CA chains or hostnames.
        if !intermediates.is_empty()
            || end_entity.as_ref().is_empty()
            || end_entity.as_ref().len() > MAX_CERT_DER_BYTES
        {
            return Err(TlsError::InvalidCertificate(CertificateError::BadEncoding));
        }
        if let Some(expected) = &self.expected_fingerprint {
            let actual = cert_fingerprint_bytes(end_entity);
            if !ct_eq_bytes(&actual, expected) {
                return Err(TlsError::InvalidCertificate(CertificateError::Other(
                    OtherError(Arc::new(CertPinMismatchError)),
                )));
            }
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[derive(Debug)]
struct LanClientVerifier {
    provider: Arc<CryptoProvider>,
}

impl ClientCertVerifier for LanClientVerifier {
    fn offer_client_auth(&self) -> bool {
        true
    }

    fn client_auth_mandatory(&self) -> bool {
        true
    }

    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, TlsError> {
        // Siphon peers present a single self-signed device leaf certificate.
        if !intermediates.is_empty()
            || end_entity.as_ref().is_empty()
            || end_entity.as_ref().len() > MAX_CERT_DER_BYTES
        {
            return Err(TlsError::InvalidCertificate(CertificateError::BadEncoding));
        }
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

pub(crate) struct DeviceIdentity {
    cert_der: CertificateDer<'static>,
    key_der: PrivateKeyDer<'static>,
    pub(crate) fingerprint: String,
    server_config: Arc<ServerConfig>,
    unpinned_client_config: Arc<ClientConfig>,
}

impl DeviceIdentity {
    fn from_der(
        cert_der: CertificateDer<'static>,
        key_der: PrivateKeyDer<'static>,
    ) -> Result<Self, String> {
        if cert_der.as_ref().is_empty() || cert_der.as_ref().len() > MAX_CERT_DER_BYTES {
            return Err("Invalid device TLS certificate".to_string());
        }
        let provider = crypto_provider();
        let certified = CertifiedKey::from_der(
            vec![cert_der.clone()],
            key_der.clone_key(),
            provider.as_ref(),
        )
        .map_err(|e| format!("Invalid device TLS credentials: {e}"))?;
        certified
            .keys_match()
            .map_err(|e| format!("Device TLS certificate and private key do not match: {e}"))?;

        let fingerprint = cert_fingerprint(&cert_der);
        let server_config = build_server_config(&provider, &cert_der, &key_der)?;
        let unpinned_client_config = build_client_config(&provider, &cert_der, &key_der, None)?;
        Ok(Self {
            cert_der,
            key_der,
            fingerprint,
            server_config,
            unpinned_client_config,
        })
    }

    fn generate_with_pem() -> Result<(Self, String, String), String> {
        let key_pair = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)
            .map_err(|e| format!("Could not generate LAN TLS key: {e}"))?;
        let mut params = CertificateParams::new(vec![LAN_SERVER_NAME.to_string()])
            .map_err(|e| format!("Could not prepare LAN TLS certificate: {e}"))?;
        params
            .distinguished_name
            .push(DnType::CommonName, "Siphon LAN Device");
        params.not_before = rcgen::date_time_ymd(2020, 1, 1);
        params.not_after = rcgen::date_time_ymd(2099, 12, 31);
        params.is_ca = IsCa::NoCa;
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![
            ExtendedKeyUsagePurpose::ServerAuth,
            ExtendedKeyUsagePurpose::ClientAuth,
        ];
        let cert = params
            .self_signed(&key_pair)
            .map_err(|e| format!("Could not sign LAN TLS certificate: {e}"))?;

        let cert_pem = cert.pem();
        let key_pem = key_pair.serialize_pem();
        let cert_der = cert.der().clone();
        let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_pair.serialize_der()));
        let identity = Self::from_der(cert_der, key_der)?;
        Ok((identity, cert_pem, key_pem))
    }

    #[cfg(test)]
    pub(crate) fn generate() -> Result<Self, String> {
        Self::generate_with_pem().map(|(identity, _, _)| identity)
    }

    pub(crate) fn load_or_create(dir: &Path) -> Result<Self, String> {
        fs::create_dir_all(dir)
            .map_err(|e| format!("Cannot create TLS storage directory {}: {e}", dir.display()))?;
        let identity_path = dir.join(IDENTITY_FILE);

        let bundle_bytes = match fs::read(&identity_path) {
            Ok(bytes) => Some(bytes),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => {
                return Err(format!(
                    "Cannot read device TLS identity {}: {err}",
                    identity_path.display()
                ));
            }
        };

        if let Some(bundle_bytes) = bundle_bytes {
            match parse_pem_identity(&bundle_bytes, &bundle_bytes) {
                Ok(identity) => return Ok(identity),
                Err(err) => {
                    log::warn!(
                        "Stored LAN TLS identity in {} is invalid ({err}); regenerating",
                        dir.display()
                    );
                }
            }
        }

        let (identity, cert_pem, key_pem) = Self::generate_with_pem()?;
        let mut bundle = String::with_capacity(cert_pem.len() + key_pem.len() + 1);
        bundle.push_str(&cert_pem);
        if !bundle.ends_with('\n') {
            bundle.push('\n');
        }
        bundle.push_str(&key_pem);
        prefs::atomic_write_bytes(&identity_path, bundle.as_bytes())
            .map_err(|e| format!("Cannot save device TLS identity: {e}"))?;
        Ok(identity)
    }

    pub(crate) fn process_default() -> Result<Arc<Self>, String> {
        static IDENTITY: OnceLock<Mutex<Option<Arc<DeviceIdentity>>>> = OnceLock::new();
        let slot = IDENTITY.get_or_init(|| Mutex::new(None));
        let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.as_ref() {
            return Ok(existing.clone());
        }
        let created = Arc::new(Self::load_or_create(&prefs::storage_dir())?);
        *guard = Some(created.clone());
        Ok(created)
    }

    pub(crate) fn tls_acceptor(&self) -> TlsAcceptor {
        TlsAcceptor::from(self.server_config.clone())
    }

    pub(crate) fn tls_connector(
        &self,
        expected_fingerprint: Option<&str>,
    ) -> Result<TlsConnector, String> {
        match expected_fingerprint {
            None => Ok(TlsConnector::from(self.unpinned_client_config.clone())),
            Some(fp) => {
                let parsed = parse_fingerprint(fp)?;
                let config = build_client_config(
                    &crypto_provider(),
                    &self.cert_der,
                    &self.key_der,
                    Some(parsed),
                )?;
                Ok(TlsConnector::from(config))
            }
        }
    }
}

fn parse_pem_identity(cert_bytes: &[u8], key_bytes: &[u8]) -> Result<DeviceIdentity, String> {
    let cert_der = CertificateDer::from_pem_slice(cert_bytes)
        .map_err(|e| format!("Invalid PEM certificate: {e}"))?;
    let key_der = PrivateKeyDer::from_pem_slice(key_bytes)
        .map_err(|e| format!("Invalid PEM private key: {e}"))?;
    DeviceIdentity::from_der(cert_der, key_der)
}

fn build_server_config(
    provider: &Arc<CryptoProvider>,
    cert_der: &CertificateDer<'static>,
    key_der: &PrivateKeyDer<'static>,
) -> Result<Arc<ServerConfig>, String> {
    let verifier = Arc::new(LanClientVerifier {
        provider: provider.clone(),
    });
    let config = ServerConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| format!("Could not configure TLS 1.3 server: {e}"))?
        .with_client_cert_verifier(verifier)
        .with_single_cert(vec![cert_der.clone()], key_der.clone_key())
        .map_err(|e| format!("Could not load server TLS certificate: {e}"))?;
    Ok(Arc::new(config))
}

fn build_client_config(
    provider: &Arc<CryptoProvider>,
    cert_der: &CertificateDer<'static>,
    key_der: &PrivateKeyDer<'static>,
    expected_fingerprint: Option<[u8; 32]>,
) -> Result<Arc<ClientConfig>, String> {
    let verifier = Arc::new(LanServerVerifier {
        provider: provider.clone(),
        expected_fingerprint,
    });
    let config = ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| format!("Could not configure TLS 1.3 client: {e}"))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_auth_cert(vec![cert_der.clone()], key_der.clone_key())
        .map_err(|e| format!("Could not load client TLS certificate: {e}"))?;
    Ok(Arc::new(config))
}

#[derive(Clone, Debug)]
pub(crate) struct TlsPeerInfo {
    pub(crate) cert_fingerprint: String,
    pub(crate) pair_exporter: [u8; 32],
}

fn is_pin_mismatch(err: &std::io::Error) -> bool {
    err.get_ref()
        .and_then(|inner| inner.downcast_ref::<TlsError>())
        .is_some_and(|tls_err| {
            matches!(
                tls_err,
                TlsError::InvalidCertificate(CertificateError::Other(other))
                    if other.0.is::<CertPinMismatchError>()
            )
        })
}

pub(crate) async fn accept_tls(
    identity: &DeviceIdentity,
    stream: TcpStream,
) -> Result<(server::TlsStream<TcpStream>, TlsPeerInfo), String> {
    let acceptor = identity.tls_acceptor();
    let tls_stream = tokio::time::timeout(TLS_HANDSHAKE_TIMEOUT, acceptor.accept(stream))
        .await
        .map_err(|_| "TLS handshake timed out".to_string())?
        .map_err(|e| format!("TLS handshake failed: {e}"))?;
    let conn = tls_stream.get_ref().1;
    let leaf = conn
        .peer_certificates()
        .and_then(|certs| certs.first())
        .ok_or_else(|| "Peer did not present a device certificate".to_string())?;
    let cert_fingerprint = cert_fingerprint(leaf);
    let pair_exporter = conn
        .export_keying_material([0u8; 32], PAIR_EXPORTER_LABEL, None)
        .map_err(|e| format!("Could not derive TLS pairing secret: {e}"))?;
    Ok((
        tls_stream,
        TlsPeerInfo {
            cert_fingerprint,
            pair_exporter,
        },
    ))
}

pub(crate) async fn connect_tls(
    identity: &DeviceIdentity,
    stream: TcpStream,
    expected_fingerprint: Option<&str>,
) -> Result<(client::TlsStream<TcpStream>, TlsPeerInfo), String> {
    let connector = identity.tls_connector(expected_fingerprint)?;
    let server_name = ServerName::try_from(LAN_SERVER_NAME)
        .map_err(|_| "Invalid internal TLS server name".to_string())?
        .to_owned();
    let tls_stream =
        tokio::time::timeout(TLS_HANDSHAKE_TIMEOUT, connector.connect(server_name, stream))
            .await
            .map_err(|_| "TLS handshake timed out".to_string())?
            .map_err(|err| {
                if is_pin_mismatch(&err) {
                    PIN_MISMATCH_MESSAGE.to_string()
                } else {
                    format!(
                        "Secure TLS handshake failed: {err}. Make sure both devices run an updated Siphon version."
                    )
                }
            })?;
    let conn = tls_stream.get_ref().1;
    let leaf = conn
        .peer_certificates()
        .and_then(|certs| certs.first())
        .ok_or_else(|| "Peer did not present a device certificate".to_string())?;
    let actual_fp = cert_fingerprint(leaf);
    if let Some(expected) = expected_fingerprint {
        let expected_bytes = parse_fingerprint(expected)?;
        let actual_bytes = cert_fingerprint_bytes(leaf);
        if !ct_eq_bytes(&actual_bytes, &expected_bytes) {
            return Err(PIN_MISMATCH_MESSAGE.to_string());
        }
    }
    let pair_exporter = conn
        .export_keying_material([0u8; 32], PAIR_EXPORTER_LABEL, None)
        .map_err(|e| format!("Could not derive TLS pairing secret: {e}"))?;
    Ok((
        tls_stream,
        TlsPeerInfo {
            cert_fingerprint: actual_fp,
            pair_exporter,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn identity_persists_and_reloads_from_disk() {
        let dir = tempfile::tempdir().unwrap();
        let first = DeviceIdentity::load_or_create(dir.path()).unwrap();
        assert_eq!(first.fingerprint.len(), 64);
        assert!(dir.path().join(IDENTITY_FILE).exists());

        let second = DeviceIdentity::load_or_create(dir.path()).unwrap();
        assert_eq!(first.fingerprint, second.fingerprint);
    }

    #[test]
    fn corrupt_identity_files_are_regenerated() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(IDENTITY_FILE), b"not a valid pem").unwrap();

        let regenerated = DeviceIdentity::load_or_create(dir.path()).unwrap();
        assert_eq!(regenerated.fingerprint.len(), 64);
        let reloaded = DeviceIdentity::load_or_create(dir.path()).unwrap();
        assert_eq!(regenerated.fingerprint, reloaded.fingerprint);
    }

    #[test]
    fn mismatched_cert_and_key_are_rejected_and_regenerated() {
        let dir = tempfile::tempdir().unwrap();
        let (id_a, cert_a, _) = DeviceIdentity::generate_with_pem().unwrap();
        let (_, _, key_b) = DeviceIdentity::generate_with_pem().unwrap();
        fs::write(dir.path().join(IDENTITY_FILE), format!("{cert_a}\n{key_b}")).unwrap();

        let regenerated = DeviceIdentity::load_or_create(dir.path()).unwrap();
        assert_ne!(regenerated.fingerprint, id_a.fingerprint);
    }

    #[test]
    fn parse_fingerprint_validates_format() {
        let id = DeviceIdentity::generate().unwrap();
        let parsed = parse_fingerprint(&id.fingerprint).unwrap();
        assert_eq!(encode_fingerprint(&parsed), id.fingerprint);
        assert_eq!(
            parse_fingerprint(&id.fingerprint.to_uppercase()).unwrap(),
            parsed
        );
        assert!(parse_fingerprint("").is_err());
        assert!(parse_fingerprint("abcd").is_err());
        assert!(parse_fingerprint(&"z".repeat(64)).is_err());
    }

    #[tokio::test]
    async fn mtls_handshake_succeeds_with_matching_pin_and_exporter_matches() {
        let server_id = Arc::new(DeviceIdentity::generate().unwrap());
        let client_id = Arc::new(DeviceIdentity::generate().unwrap());
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();

        let srv_id = server_id.clone();
        let server_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (mut tls, info) = accept_tls(&srv_id, stream).await.unwrap();
            let mut buf = [0u8; 5];
            tls.read_exact(&mut buf).await.unwrap();
            assert_eq!(&buf, b"hello");
            tls.write_all(b"world").await.unwrap();
            tls.shutdown().await.unwrap();
            info
        });

        let stream = TcpStream::connect(addr).await.unwrap();
        let (mut tls, client_info) = connect_tls(&client_id, stream, Some(&server_id.fingerprint))
            .await
            .unwrap();
        tls.write_all(b"hello").await.unwrap();
        tls.flush().await.unwrap();
        let mut reply = [0u8; 5];
        tls.read_exact(&mut reply).await.unwrap();
        assert_eq!(&reply, b"world");
        let _ = tls.shutdown().await;

        let server_info = server_task.await.unwrap();
        assert_eq!(client_info.cert_fingerprint, server_id.fingerprint);
        assert_eq!(server_info.cert_fingerprint, client_id.fingerprint);
        assert_eq!(client_info.pair_exporter, server_info.pair_exporter);
    }

    #[tokio::test]
    async fn pinned_client_rejects_mismatched_server_certificate() {
        let server_id = Arc::new(DeviceIdentity::generate().unwrap());
        let wrong_id = Arc::new(DeviceIdentity::generate().unwrap());
        let client_id = Arc::new(DeviceIdentity::generate().unwrap());
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();

        let srv_id = server_id.clone();
        let server_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            accept_tls(&srv_id, stream).await
        });

        let stream = TcpStream::connect(addr).await.unwrap();
        let err = connect_tls(&client_id, stream, Some(&wrong_id.fingerprint))
            .await
            .unwrap_err();
        assert_eq!(err, PIN_MISMATCH_MESSAGE);
        assert!(server_task.await.unwrap().is_err());
    }

    #[tokio::test]
    async fn server_rejects_plaintext_client() {
        let server_id = Arc::new(DeviceIdentity::generate().unwrap());
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();

        let srv_id = server_id.clone();
        let server_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            accept_tls(&srv_id, stream).await
        });

        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream
            .write_all(b"{\"type\":\"text\",\"text\":\"plaintext\"}\n")
            .await
            .unwrap();
        let _ = stream.shutdown().await;

        assert!(server_task.await.unwrap().is_err());
    }

    #[tokio::test]
    async fn server_rejects_tls_client_without_client_certificate() {
        let server_id = Arc::new(DeviceIdentity::generate().unwrap());
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();

        let srv_id = server_id.clone();
        let server_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            accept_tls(&srv_id, stream).await
        });

        let provider = crypto_provider();
        let no_auth_config = ClientConfig::builder_with_provider(provider.clone())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(LanServerVerifier {
                provider,
                expected_fingerprint: None,
            }))
            .with_no_client_auth();
        let connector = TlsConnector::from(Arc::new(no_auth_config));
        let stream = TcpStream::connect(addr).await.unwrap();
        let server_name = ServerName::try_from(LAN_SERVER_NAME).unwrap().to_owned();
        if let Ok(mut tls) = connector.connect(server_name, stream).await {
            // In TLS 1.3 the server validates the client certificate after the
            // client's Finished flight, so the fatal alert arrives on first read.
            let mut buf = [0u8; 16];
            assert!(tls.read(&mut buf).await.is_err());
        }

        assert!(server_task.await.unwrap().is_err());
    }
}
