use crate::config::{AppConfig, CloudAccount, ConnectionMode, PrinterConfig};
use crate::telemetry::{PrintState, PrinterTelemetry};
use rumqttc::{AsyncClient, Event, Incoming, MqttOptions, QoS, TlsConfiguration, Transport};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, Error as TlsError, RootCertStore, SignatureScheme};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;

#[derive(Clone, Debug)]
pub enum NotificationEvent {
    PrintFinished { printer: String, job: String },
    PrintFailed { printer: String },
    PrintPaused { printer: String },
    HmsAlert { printer: String, code: String },
}

pub type TelemetryMap = Arc<Mutex<HashMap<String, PrinterTelemetry>>>;
pub type UiNotifier = Arc<dyn Fn(Option<NotificationEvent>) + Send + Sync>;

/// Self-signed TLS verifier used ONLY for local LAN Bambu printers on port 8883/6000.
#[derive(Debug)]
pub struct NoCertVerifier;

impl ServerCertVerifier for NoCertVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![
            SignatureScheme::RSA_PKCS1_SHA256,
            SignatureScheme::RSA_PKCS1_SHA384,
            SignatureScheme::RSA_PKCS1_SHA512,
            SignatureScheme::ECDSA_NISTP256_SHA256,
            SignatureScheme::ECDSA_NISTP384_SHA384,
            SignatureScheme::ECDSA_NISTP521_SHA512,
            SignatureScheme::RSA_PSS_SHA256,
            SignatureScheme::RSA_PSS_SHA384,
            SignatureScheme::RSA_PSS_SHA512,
            SignatureScheme::ED25519,
        ]
    }
}

#[allow(deprecated)]
pub fn build_insecure_tls_config() -> Arc<ClientConfig> {
    let cfg = ClientConfig::builder()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(NoCertVerifier))
        .with_no_client_auth();
    Arc::new(cfg)
}

#[allow(deprecated)]
pub fn build_webpki_tls_config() -> Arc<ClientConfig> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let cfg = ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    Arc::new(cfg)
}

/// Runs MQTT tasks for all configured printers and restarts cleanly whenever `config_rx` changes.
pub async fn run_mqtt_supervisor(
    mut config_rx: watch::Receiver<AppConfig>,
    telemetry: TelemetryMap,
    notify_ui: UiNotifier,
) {
    let mut handles: Vec<tokio::task::JoinHandle<()>> = Vec::new();

    loop {
        // Cancel existing printer workers
        for h in handles.drain(..) {
            h.abort();
        }

        let cfg = config_rx.borrow().clone();

        // Sync telemetry map with configured printers (or demo printer)
        {
            let mut map = telemetry.lock().unwrap();
            let mut keep_ids = Vec::new();

            if cfg.demo_mode || cfg.printers.is_empty() {
                let demo = PrinterTelemetry::demo();
                keep_ids.push(demo.printer_id.clone());
                map.entry(demo.printer_id.clone()).or_insert(demo);
            }

            for p in &cfg.printers {
                keep_ids.push(p.id.clone());
                map.entry(p.id.clone())
                    .and_modify(|existing| {
                        existing.name = p.name.clone();
                        existing.model = p.model.clone();
                        existing.connection_mode = p.connection.clone();
                    })
                    .or_insert_with(|| {
                        PrinterTelemetry::new(
                            p.id.clone(),
                            p.name.clone(),
                            p.model.clone(),
                            p.connection.clone(),
                        )
                    });
            }

            map.retain(|k, _| keep_ids.contains(k));
        }
        notify_ui(None);

        // Spawn one lightweight async task per real printer
        for printer in cfg.printers.clone() {
            let cloud = cfg.cloud.clone();
            let telem = telemetry.clone();
            let cb = notify_ui.clone();
            let h = tokio::spawn(async move {
                run_printer_mqtt_loop(printer, cloud, telem, cb).await;
            });
            handles.push(h);
        }

        if config_rx.changed().await.is_err() {
            break;
        }
    }

    for h in handles {
        h.abort();
    }
}

async fn run_printer_mqtt_loop(
    printer: PrinterConfig,
    cloud: CloudAccount,
    telemetry: TelemetryMap,
    notify_ui: UiNotifier,
) {
    let mut backoff_secs = 3u64;

    loop {
        let (host, username, password, tls_cfg) = match printer.connection {
            ConnectionMode::Lan => {
                if printer.ip.trim().is_empty()
                    || printer.serial.trim().is_empty()
                    || printer.access_code.trim().is_empty()
                {
                    set_error(
                        &telemetry,
                        &printer.id,
                        "Missing IP, Serial, or Access Code",
                    );
                    notify_ui(None);
                    tokio::time::sleep(Duration::from_secs(15)).await;
                    continue;
                }
                (
                    printer.ip.trim().to_string(),
                    "bblp".to_string(),
                    printer.access_code.trim().to_string(),
                    build_insecure_tls_config(),
                )
            }
            ConnectionMode::Cloud => {
                if !cloud.is_signed_in() || printer.serial.trim().is_empty() {
                    set_error(
                        &telemetry,
                        &printer.id,
                        "Bambu Cloud account not signed in",
                    );
                    notify_ui(None);
                    tokio::time::sleep(Duration::from_secs(15)).await;
                    continue;
                }
                (
                    cloud.region.mqtt_host().to_string(),
                    format!("u_{}", cloud.uid),
                    cloud.access_token.clone(),
                    build_webpki_tls_config(),
                )
            }
        };

        let client_id = format!(
            "bambustatus_{}_{}",
            printer.serial.chars().take(10).collect::<String>(),
            chrono::Local::now().timestamp() % 10000
        );
        let mut opts = MqttOptions::new(client_id, host, 8883);
        opts.set_credentials(username, password);
        opts.set_keep_alive(Duration::from_secs(30));
        opts.set_max_packet_size(512 * 1024, 64 * 1024);
        opts.set_transport(Transport::tls_with_config(TlsConfiguration::Rustls(tls_cfg)));

        let (client, mut eventloop) = AsyncClient::new(opts, 32);
        let report_topic = format!("device/{}/report", printer.serial.trim());
        let request_topic = format!("device/{}/request", printer.serial.trim());

        let mut last_pushall = tokio::time::Instant::now() - Duration::from_secs(300);

        loop {
            match eventloop.poll().await {
                Ok(Event::Incoming(Incoming::ConnAck(_))) => {
                    backoff_secs = 3;
                    let _ = client.subscribe(&report_topic, QoS::AtMostOnce).await;
                    let _ = send_pushall(&client, &request_topic).await;
                    last_pushall = tokio::time::Instant::now();
                    if let Ok(mut map) = telemetry.lock() {
                        if let Some(t) = map.get_mut(&printer.id) {
                            t.connected = true;
                            t.connection_error = None;
                        }
                    }
                    notify_ui(None);
                }
                Ok(Event::Incoming(Incoming::Publish(pub_msg))) => {
                    let notif = {
                        let mut map = telemetry.lock().unwrap();
                        if let Some(t) = map.get_mut(&printer.id) {
                            let prev_state = t.state.clone();
                            let prev_hms_count = t.hms_alerts.len();
                            if t.merge_mqtt_json(&pub_msg.payload) {
                                detect_notification(t, &prev_state, prev_hms_count)
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    };
                    notify_ui(notif);

                    // Periodic full sync every 5 minutes (very lightweight, keeps state accurate)
                    if last_pushall.elapsed() > Duration::from_secs(300) {
                        let _ = send_pushall(&client, &request_topic).await;
                        last_pushall = tokio::time::Instant::now();
                    }
                }
                Ok(_) => {}
                Err(e) => {
                    set_error(&telemetry, &printer.id, &format!("MQTT disconnected: {e}"));
                    notify_ui(None);
                    break;
                }
            }
        }

        tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
        backoff_secs = (backoff_secs * 2).min(30);
    }
}

async fn send_pushall(client: &AsyncClient, request_topic: &str) -> Result<(), rumqttc::ClientError> {
    let payload = br#"{"pushing":{"sequence_id":"0","command":"pushall","version":1,"push_target":1}}"#;
    client
        .publish(request_topic, QoS::AtMostOnce, false, payload.as_slice())
        .await
}

fn set_error(telemetry: &TelemetryMap, id: &str, msg: &str) {
    if let Ok(mut map) = telemetry.lock() {
        if let Some(t) = map.get_mut(id) {
            t.connected = false;
            t.state = PrintState::Offline;
            t.connection_error = Some(msg.to_string());
        }
    }
}

fn detect_notification(
    t: &PrinterTelemetry,
    prev_state: &PrintState,
    prev_hms_count: usize,
) -> Option<NotificationEvent> {
    if *prev_state == PrintState::Running {
        match t.state {
            PrintState::Finish => {
                let job = if !t.subtask_name.is_empty() {
                    t.subtask_name.clone()
                } else {
                    "Print".to_string()
                };
                return Some(NotificationEvent::PrintFinished {
                    printer: t.name.clone(),
                    job,
                });
            }
            PrintState::Failed => {
                return Some(NotificationEvent::PrintFailed {
                    printer: t.name.clone(),
                });
            }
            PrintState::Pause => {
                return Some(NotificationEvent::PrintPaused {
                    printer: t.name.clone(),
                });
            }
            _ => {}
        }
    }
    if t.hms_alerts.len() > prev_hms_count {
        if let Some(alert) = t.hms_alerts.last() {
            return Some(NotificationEvent::HmsAlert {
                printer: t.name.clone(),
                code: alert.code.clone(),
            });
        }
    }
    None
}
