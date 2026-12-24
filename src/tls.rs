//! Volitelné HTTPS (TLS přes rustls) vedle výchozího HTTP.
//!
//! Výchozí chování se nemění: bez `https_enabled = true` server
//! naslouchá jen HTTP na `listen_port`, jak očekává herní
//! klient. Se zapnutým HTTPS přibude druhý listener na
//! `https_port` se stejnými routami (dashboard i API), HTTP
//! běží dál – zapnutí HTTPS tak hru nerozbije a dashboard jde
//! používat přes šifrované spojení. Cookies dashboardů pak
//! dostanou příznak `Secure` (viz `routes::dashboard`), takže
//! přihlášení do dashboardu patří na HTTPS adresu.
//!
//! Certifikát a klíč jsou PEM soubory z konfigurace
//! (`https_cert_path` / `https_key_path`, např. `fullchain.pem`
//! a `privkey.pem` z Let's Encrypt, klíč bez hesla). Chybějící
//! nebo neplatný soubor znamená srozumitelnou chybu při startu
//! a server vůbec nenastartuje – žádný tichý fallback na HTTP,
//! provozovatel by jinak věřil, že běží HTTPS, a neběželo by.

use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ConnectInfo;
use axum::http::Request;
use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use hyper_util::server::graceful::GracefulShutdown;
use hyper_util::service::TowerToHyperService;
use rustls::ServerConfig;
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use tower::ServiceExt;

use crate::app::AppService;
use crate::config::Config;

/// Limit na TLS handshake jednoho spojení, aby pomalý klient
/// nedržel spojení otevřené donekonečna.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Po signálu k ukončení se na doběhnutí HTTPS spojení čeká
/// nejdéle tak dlouho (graceful shutdown jako u HTTP).
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
pub enum TlsError {
    #[error(
        "https_port nesmí být 0 – nastav platný port pro HTTPS \
         (výchozí 8443), nebo https_enabled vypni"
    )]
    ZeroPort,
    #[error(
        "https_port ({https_port}) se nesmí rovnat listen_port ({listen_port}): \
         HTTP listener pro herního klienta běží dál a HTTPS potřebuje vlastní \
         port (např. 8443)"
    )]
    PortConflict { https_port: u16, listen_port: u16 },
    #[error("{field} je prázdné – nastav cestu k PEM souboru, nebo https_enabled vypni")]
    EmptyPath { field: &'static str },
    #[error(
        "nelze načíst HTTPS certifikát {path}: {source}. \
         Zkontroluj https_cert_path – soubor musí existovat a obsahovat \
         certifikát (řetěz) v PEM formátu, např. fullchain.pem"
    )]
    Cert {
        path: PathBuf,
        #[source]
        source: rustls_pki_types::pem::Error,
    },
    #[error(
        "HTTPS certifikát {path} neobsahuje žádný certifikát v PEM formátu \
         (chybí blok -----BEGIN CERTIFICATE-----)"
    )]
    NoCerts { path: PathBuf },
    #[error(
        "nelze načíst privátní klíč {path}: {source}. \
         Zkontroluj https_key_path – soubor musí existovat a obsahovat \
         nešifrovaný klíč v PEM formátu (PKCS#8/RSA/EC), např. privkey.pem"
    )]
    Key {
        path: PathBuf,
        #[source]
        source: rustls_pki_types::pem::Error,
    },
    #[error(
        "HTTPS certifikát a klíč nejdou použít dohromady ({source}). \
         Klíč musí patřit k certifikátu a být nešifrovaný; \
         server kvůli tomu nenastartoval, žádný fallback na HTTP"
    )]
    InvalidPair {
        #[source]
        source: rustls::Error,
    },
}

/// Připraví rustls konfiguraci podle `https_*` voleb.
///
/// `Ok(None)` = HTTPS je vypnuté (výchozí) a cesty k certifikátu
/// se vůbec nekontrolují. Při zapnutém HTTPS vrací chybu pro
/// každou neplatnou kombinaci, aby start selhal nahlas.
pub fn https_server_config(config: &Config) -> Result<Option<Arc<ServerConfig>>, TlsError> {
    if !config.https_enabled {
        return Ok(None);
    }
    if config.https_port == 0 {
        return Err(TlsError::ZeroPort);
    }
    if config.https_port == config.listen_port {
        return Err(TlsError::PortConflict {
            https_port: config.https_port,
            listen_port: config.listen_port,
        });
    }
    if config.https_cert_path.as_os_str().is_empty() {
        return Err(TlsError::EmptyPath {
            field: "https_cert_path",
        });
    }
    if config.https_key_path.as_os_str().is_empty() {
        return Err(TlsError::EmptyPath {
            field: "https_key_path",
        });
    }

    let certs: Vec<CertificateDer<'static>> =
        CertificateDer::pem_file_iter(&config.https_cert_path)
            .map_err(|source| TlsError::Cert {
                path: config.https_cert_path.clone(),
                source,
            })?
            .collect::<Result<_, _>>()
            .map_err(|source| TlsError::Cert {
                path: config.https_cert_path.clone(),
                source,
            })?;
    if certs.is_empty() {
        return Err(TlsError::NoCerts {
            path: config.https_cert_path.clone(),
        });
    }
    let key =
        PrivateKeyDer::from_pem_file(&config.https_key_path).map_err(|source| TlsError::Key {
            path: config.https_key_path.clone(),
            source,
        })?;

    // Explicitní aws-lc-rs provider (stejný jako reqwest):
    // v závislostech je vedle něj i ring (lettre), takže by si
    // rustls sám vybrat neuměl a `ServerConfig::builder()` by
    // panikařil.
    let mut server_config = ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|source| TlsError::InvalidPair { source })?
    .with_no_client_auth()
    .with_single_cert(certs, key)
    .map_err(|source| TlsError::InvalidPair { source })?;
    // Servíruje se HTTP/1.1 (jako herní API); ALPN to klientům
    // řekne rovnou, prohlížeče s tím nemají problém.
    server_config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Some(Arc::new(server_config)))
}

/// Obsluhuje HTTPS listener se stejnou axum aplikací jako HTTP,
/// včetně `ConnectInfo` (skutečná IP klienta pro rate limiting).
/// Skončí po `shutdown` signálu a doběhnutí rozběhnutých spojení.
pub async fn serve_https(
    listener: TcpListener,
    server_config: Arc<ServerConfig>,
    service: AppService,
    shutdown: impl Future<Output = ()>,
) -> std::io::Result<()> {
    let acceptor = TlsAcceptor::from(server_config);
    let graceful = GracefulShutdown::new();
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            biased;
            () = &mut shutdown => break,
            accepted = listener.accept() => {
                let (stream, addr) = match accepted {
                    Ok(pair) => pair,
                    Err(err) => {
                        // Přechodná chyba acceptu (např. dočasně
                        // vyčerpané file descriptory) nesmí HTTPS
                        // shodit natrvalo; krátká pauza proti
                        // busy-loopu a jede se dál.
                        tracing::warn!(%err, "HTTPS accept selhal, zkouším dál");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    }
                };
                let acceptor = acceptor.clone();
                let service = service.clone();
                let watcher = graceful.watcher();
                tokio::spawn(async move {
                    let tls_stream = match tokio::time::timeout(
                        HANDSHAKE_TIMEOUT,
                        acceptor.accept(stream),
                    )
                    .await
                    {
                        Ok(Ok(stream)) => stream,
                        Ok(Err(err)) => {
                            // Typicky klient mluvící plain HTTP na
                            // HTTPS port, nebo neplatný certifikát
                            // na jeho straně; spojení prostě padá.
                            tracing::debug!(%err, %addr, "TLS handshake selhal");
                            return;
                        }
                        Err(_) => {
                            tracing::debug!(%addr, "TLS handshake vypršel");
                            return;
                        }
                    };
                    let hyper_service = TowerToHyperService::new(tower::service_fn(
                        move |mut request: Request<Incoming>| {
                            let service = service.clone();
                            async move {
                                request
                                    .extensions_mut()
                                    .insert(ConnectInfo::<SocketAddr>(addr));
                                service
                                    .oneshot(request.map(axum::body::Body::new))
                                    .await
                            }
                        },
                    ));
                    let connection = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(tls_stream), hyper_service);
                    if let Err(err) = watcher.watch(connection).await {
                        tracing::debug!(%err, %addr, "HTTPS spojení skončilo chybou");
                    }
                });
            }
        }
    }
    if tokio::time::timeout(SHUTDOWN_TIMEOUT, graceful.shutdown())
        .await
        .is_err()
    {
        tracing::warn!("HTTPS spojení se nestihla ukončit, pokračuji v ukončování");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn https_config() -> Config {
        Config {
            https_enabled: true,
            ..Config::default()
        }
    }

    #[test]
    fn disabled_https_ignores_missing_cert() {
        // Výchozí stav: HTTPS vypnuté, cert.pem nemusí existovat.
        let config = Config {
            https_cert_path: PathBuf::from("neexistuje/cert.pem"),
            https_key_path: PathBuf::from("neexistuje/key.pem"),
            ..Config::default()
        };
        assert!(https_server_config(&config).unwrap().is_none());
    }

    #[test]
    fn enabled_https_with_missing_cert_is_clear_error() {
        let config = Config {
            https_cert_path: PathBuf::from("neexistuje/cert.pem"),
            https_key_path: PathBuf::from("neexistuje/key.pem"),
            ..https_config()
        };
        let err = https_server_config(&config).unwrap_err();
        let message = err.to_string();
        assert!(message.contains("certifikát"), "{message}");
        assert!(message.contains("neexistuje/cert.pem"), "{message}");
        assert!(message.contains("https_cert_path"), "{message}");
    }

    #[test]
    fn enabled_https_with_garbage_cert_is_clear_error() {
        let dir = std::env::temp_dir().join(format!("gsr-tls-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let cert_path = dir.join("cert.pem");
        std::fs::write(&cert_path, "tohle není PEM\n").unwrap();
        let config = Config {
            https_cert_path: cert_path,
            ..https_config()
        };
        let err = https_server_config(&config).unwrap_err();
        assert!(err.to_string().contains("certifikát"), "{err}");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn enabled_https_with_missing_key_is_clear_error() {
        // Certifikát projde až po načtení klíče, takže pro
        // test chybějícího klíče stačí platný PEM blok
        // certifikátu; obsah DER se ověřuje až s klíčem.
        let dir = std::env::temp_dir().join(format!("gsr-tls-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let cert_path = dir.join("cert.pem");
        std::fs::write(
            &cert_path,
            "-----BEGIN CERTIFICATE-----\nAA==\n-----END CERTIFICATE-----\n",
        )
        .unwrap();
        let config = Config {
            https_cert_path: cert_path,
            https_key_path: dir.join("key.pem"),
            ..https_config()
        };
        let err = https_server_config(&config).unwrap_err();
        let message = err.to_string();
        assert!(message.contains("klíč"), "{message}");
        assert!(message.contains("https_key_path"), "{message}");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn https_port_must_differ_from_listen_port() {
        let config = Config {
            https_port: 4242,
            ..https_config()
        };
        let err = https_server_config(&config).unwrap_err();
        assert!(err.to_string().contains("https_port"), "{err}");

        let zero = Config {
            https_port: 0,
            ..https_config()
        };
        assert!(https_server_config(&zero).is_err());
    }
}
