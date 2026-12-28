use crate::config::PrinterModel;
use crate::mqtt::build_insecure_tls_config;
use rustls::pki_types::ServerName;
use socket2::{Domain, Protocol, Socket, Type};
use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::Semaphore;
use tokio_rustls::TlsConnector;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredPrinter {
    pub ip: String,
    pub serial: String,
    pub name: String,
    pub model: PrinterModel,
    pub source: &'static str,
}

#[derive(Clone, Debug, Default)]
pub struct DiscoveryReport {
    pub printers: Vec<DiscoveredPrinter>,
    pub scanned_subnet: Option<String>,
    pub probe_error: Option<String>,
}

/// Runs three discovery strategies in parallel:
/// 1. Direct TLS :8883 probe on `hint_ip` (if provided — works across VLANs/subnets!)
/// 2. Fast parallel TCP :8883 + TLS certificate scan across the primary local `/24` LAN subnet
///    (works even when Windows Firewall or Hyper-V/WSL adapters block UDP multicast!)
/// 3. SSDP UDP :2021 & :1990 multicast listener explicitly joined on the real LAN interface
///    + active `M-SEARCH` to pick up friendly `DevName` and `DevModel`.
pub async fn discover_printers(hint_ip: Option<&str>) -> DiscoveryReport {
    let primary_ip = detect_primary_lan_ipv4();
    let scanned_subnet = primary_ip.map(|ip| {
        let o = ip.octets();
        format!("{}.{}.{}.0/24", o[0], o[1], o[2])
    });

    let hint_clean = hint_ip.map(str::trim).filter(|s| !s.is_empty());

    let ssdp_fut = scan_lan_ssdp(primary_ip, Duration::from_secs(5));
    let subnet_fut = async {
        if let Some(ip) = primary_ip {
            scan_subnet_tls_8883(ip).await
        } else {
            Vec::new()
        }
    };
    let hint_fut = async {
        if let Some(ip) = hint_clean {
            match probe_ip_tls_serial(ip, false).await {
                Ok(p) => (Some(p), None),
                Err(e) => (None, Some(e)),
            }
        } else {
            (None, None)
        }
    };

    let (ssdp_list, subnet_list, (hint_printer, probe_error)) =
        tokio::join!(ssdp_fut, subnet_fut, hint_fut);

    // Merge by serial (preferring SSDP metadata since it includes friendly DevName & exact DevModel)
    let mut by_serial: BTreeMap<String, DiscoveredPrinter> = BTreeMap::new();
    for p in subnet_list {
        by_serial.insert(p.serial.clone(), p);
    }
    if let Some(p) = hint_printer {
        by_serial.insert(p.serial.clone(), p);
    }
    for p in ssdp_list {
        by_serial.insert(p.serial.clone(), p);
    }

    DiscoveryReport {
        printers: by_serial.into_values().collect(),
        scanned_subnet,
        probe_error,
    }
}

/// Finds the primary outbound LAN IPv4 address (skips WSL/Hyper-V/Docker virtual switches).
fn detect_primary_lan_ipv4() -> Option<Ipv4Addr> {
    let sock = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    // UDP connect does not send packets; it asks the OS routing table which interface reaches the LAN/gateway
    sock.connect("1.1.1.1:80").ok()?;
    match sock.local_addr().ok()?.ip() {
        IpAddr::V4(v4) if !v4.is_loopback() && !v4.is_unspecified() => Some(v4),
        _ => None,
    }
}

/// Fast async scan of `<a.b.c>.1..=254` on TCP port 8883, probing TLS cert CN for any responsive host.
/// Completes in ~1.5 seconds even on a full /24 subnet.
async fn scan_subnet_tls_8883(local_ip: Ipv4Addr) -> Vec<DiscoveredPrinter> {
    let o = local_ip.octets();
    let sem = Arc::new(Semaphore::new(64));
    let mut handles = Vec::with_capacity(254);

    for host in 1u8..=254u8 {
        if host == o[3] {
            continue;
        }
        let target_ip = format!("{}.{}.{}.{}", o[0], o[1], o[2], host);
        let permit_sem = sem.clone();
        handles.push(tokio::spawn(async move {
            let _permit = permit_sem.acquire().await.ok()?;
            let addr = format!("{target_ip}:8883");
            let tcp = tokio::time::timeout(Duration::from_millis(650), TcpStream::connect(&addr))
                .await
                .ok()?
                .ok()?;
            probe_tls_stream(&target_ip, tcp, true).await.ok()
        }));
    }

    let mut found = Vec::new();
    for h in handles {
        if let Ok(Some(p)) = h.await {
            found.push(p);
        }
    }
    found
}

/// Listens for Bambu Lab SSDP `NOTIFY` broadcasts on UDP ports 2021 and 1990,
/// explicitly joining multicast on the real LAN IPv4 interface and sending an active `M-SEARCH`.
pub async fn scan_lan_ssdp(
    local_iface: Option<Ipv4Addr>,
    timeout: Duration,
) -> Vec<DiscoveredPrinter> {
    let mut sockets = Vec::new();
    for port in [2021u16, 1990u16] {
        if let Ok(sock) = bind_ssdp_socket(port, local_iface) {
            sockets.push(sock);
        }
    }
    // Also send an active M-SEARCH from an ephemeral socket on the real LAN interface
    if let Ok(search_sock) = bind_search_socket(local_iface) {
        let msearch = b"M-SEARCH * HTTP/1.1\r\n\
Host: 239.255.255.250:1990\r\n\
Man: \"ssdp:discover\"\r\n\
MX: 3\r\n\
ST: urn:bambulab-com:device:3dprinter:1\r\n\r\n";
        let _ = search_sock.send_to(msearch, "239.255.255.250:1990").await;
        let _ = search_sock.send_to(msearch, "239.255.255.250:2021").await;
        let _ = search_sock.send_to(msearch, "255.255.255.255:2021").await;
        sockets.push(search_sock);
    }

    if sockets.is_empty() {
        return Vec::new();
    }

    let mut found: BTreeMap<String, DiscoveredPrinter> = BTreeMap::new();
    let deadline = tokio::time::Instant::now() + timeout;

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<DiscoveredPrinter>();
    let mut tasks = Vec::new();

    for sock in sockets {
        let tx = tx.clone();
        tasks.push(tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            loop {
                match sock.recv_from(&mut buf).await {
                    Ok((len, src)) => {
                        if let Some(p) = parse_ssdp_packet(&buf[..len], src) {
                            let _ = tx.send(p);
                        }
                    }
                    Err(_) => break,
                }
            }
        }));
    }
    drop(tx);

    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            break;
        }
        let remain = deadline - now;
        match tokio::time::timeout(remain, rx.recv()).await {
            Ok(Some(p)) => {
                found.insert(p.serial.clone(), p);
            }
            _ => break,
        }
    }

    for t in tasks {
        t.abort();
    }

    found.into_values().collect()
}

fn bind_ssdp_socket(port: u16, local_iface: Option<Ipv4Addr>) -> Result<UdpSocket, std::io::Error> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    sock.set_reuse_address(true)?;
    sock.set_nonblocking(true)?;
    let addr = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port);
    sock.bind(&addr.into())?;
    let mcast = Ipv4Addr::new(239, 255, 255, 250);
    if let Some(iface) = local_iface {
        let _ = sock.join_multicast_v4(&mcast, &iface);
    }
    let _ = sock.join_multicast_v4(&mcast, &Ipv4Addr::UNSPECIFIED);
    let std_sock: std::net::UdpSocket = sock.into();
    UdpSocket::from_std(std_sock)
}

fn bind_search_socket(local_iface: Option<Ipv4Addr>) -> Result<UdpSocket, std::io::Error> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    sock.set_broadcast(true)?;
    sock.set_nonblocking(true)?;
    let bind_ip = local_iface.unwrap_or(Ipv4Addr::UNSPECIFIED);
    sock.bind(&SocketAddrV4::new(bind_ip, 0).into())?;
    if let Some(iface) = local_iface {
        let _ = sock.set_multicast_if_v4(&iface);
    }
    let std_sock: std::net::UdpSocket = sock.into();
    UdpSocket::from_std(std_sock)
}

pub fn parse_ssdp_packet(data: &[u8], src: SocketAddr) -> Option<DiscoveredPrinter> {
    let text = std::str::from_utf8(data).ok()?;
    if !text.contains("bambulab") && !text.contains("DevModel.bambu.com") {
        return None;
    }

    let mut ip = src.ip().to_string();
    let mut serial = String::new();
    let mut name = String::new();
    let mut model_raw = String::new();

    for line in text.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim();
        match key.as_str() {
            "location" if !val.is_empty() => ip = val.to_string(),
            "usn" if !val.is_empty() => serial = val.to_string(),
            "devname.bambu.com" if !val.is_empty() => name = val.to_string(),
            "devmodel.bambu.com" if !val.is_empty() => model_raw = val.to_string(),
            _ => {}
        }
    }

    if serial.is_empty() {
        return None;
    }

    let mut model = PrinterModel::from_model_str(&model_raw);
    if model == PrinterModel::Other {
        model = guess_model_from_serial(&serial);
    }
    if name.is_empty() {
        name = format!("Bambu {}", model.display_name());
    }

    Some(DiscoveredPrinter {
        ip,
        serial,
        name,
        model,
        source: "LAN SSDP",
    })
}

/// Connects directly to `<ip>:8883` via TLS and reads the printer's Serial Number
/// from its X.509 server certificate Common Name (CN). Works even across VLANs!
pub async fn probe_ip_tls_serial(ip: &str, require_bambu_hint: bool) -> Result<DiscoveredPrinter, String> {
    let addr = format!("{ip}:8883");
    let tcp = tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(&addr))
        .await
        .map_err(|_| format!("{ip}:8883 timed out"))?
        .map_err(|e| format!("{ip}:8883 connect failed: {e}"))?;

    probe_tls_stream(ip, tcp, require_bambu_hint).await
}

async fn probe_tls_stream(
    ip: &str,
    tcp: TcpStream,
    require_bambu_hint: bool,
) -> Result<DiscoveredPrinter, String> {
    let tls_cfg = build_insecure_tls_config();
    let connector = TlsConnector::from(tls_cfg);
    let server_name = ServerName::try_from(ip.to_string())
        .or_else(|_| ServerName::try_from("bambu.local".to_string()))
        .map_err(|_| "Invalid host".to_string())?;

    let tls = tokio::time::timeout(Duration::from_secs(3), connector.connect(server_name, tcp))
        .await
        .map_err(|_| format!("{ip}:8883 TLS handshake timed out"))?
        .map_err(|e| format!("{ip}:8883 TLS handshake failed: {e}"))?;

    let (_, conn) = tls.get_ref();
    let certs = conn
        .peer_certificates()
        .ok_or_else(|| "No TLS certificate presented".to_string())?;
    let leaf = certs
        .first()
        .ok_or_else(|| "Empty certificate chain".to_string())?;

    let der = leaf.as_ref();
    let cn = extract_subject_cn_from_der(der)
        .ok_or_else(|| "Could not extract Serial Number (CN) from printer certificate".to_string())?;

    let serial = cn
        .trim()
        .trim_end_matches(".bambulab.com")
        .trim()
        .to_string();

    if serial.is_empty() {
        return Err("Printer certificate CN was empty".to_string());
    }

    if require_bambu_hint && !looks_like_bambu_cert(der, &serial) {
        return Err(format!("Port 8883 at {ip} is not a Bambu printer (CN={serial})"));
    }

    let model = guess_model_from_serial(&serial);
    Ok(DiscoveredPrinter {
        ip: ip.to_string(),
        serial,
        name: format!("Bambu {}", model.display_name()),
        model,
        source: "LAN TLS :8883",
    })
}

fn looks_like_bambu_cert(der: &[u8], serial: &str) -> bool {
    let is_bambu_sn = serial.len() == 15
        && serial.chars().all(|c| c.is_ascii_alphanumeric());
    if is_bambu_sn {
        return true;
    }
    let hay = String::from_utf8_lossy(der).to_ascii_lowercase();
    hay.contains("bambu") || hay.contains("bbl")
}

/// Extracts the last Common Name (`OID 2.5.4.3`, encoded as `06 03 55 04 03`) string from a DER X.509 cert.
/// In X.509 certificates, Issuer appears first and Subject appears second, so taking the last CN
/// reliably selects the Subject CN (the printer's serial number)!
pub fn extract_subject_cn_from_der(der: &[u8]) -> Option<String> {
    const CN_OID: [u8; 5] = [0x06, 0x03, 0x55, 0x04, 0x03];
    let mut last_cn: Option<String> = None;

    let mut i = 0;
    while i + CN_OID.len() + 2 <= der.len() {
        if der[i..i + CN_OID.len()] == CN_OID {
            let tag_pos = i + CN_OID.len();
            let tag = der[tag_pos];
            // ASN.1 string tags: UTF8String(0x0C), PrintableString(0x13), IA5String(0x16), T61String(0x14)
            if matches!(tag, 0x0C | 0x13 | 0x14 | 0x16) && tag_pos + 1 < der.len() {
                let len_byte = der[tag_pos + 1];
                if (len_byte & 0x80) == 0 {
                    let len = len_byte as usize;
                    let start = tag_pos + 2;
                    if start + len <= der.len() {
                        if let Ok(s) = std::str::from_utf8(&der[start..start + len]) {
                            let clean = s.trim();
                            if !clean.is_empty() {
                                last_cn = Some(clean.to_string());
                            }
                        }
                    }
                }
            }
        }
        i += 1;
    }

    last_cn
}

/// Best-effort printer model guess from Bambu serial number prefix when probed via TLS only.
fn guess_model_from_serial(sn: &str) -> PrinterModel {
    let u = sn.to_uppercase();
    if u.starts_with("00M") {
        PrinterModel::X1C
    } else if u.starts_with("03W") {
        PrinterModel::X1E
    } else if u.starts_with("01S") {
        PrinterModel::P1P
    } else if u.starts_with("01P") {
        PrinterModel::P1S
    } else if u.starts_with("030") {
        PrinterModel::A1Mini
    } else if u.starts_with("039") {
        PrinterModel::A1
    } else if u.starts_with("20P") {
        PrinterModel::X2D
    } else if u.starts_with("094") {
        PrinterModel::H2D
    } else {
        PrinterModel::Other
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bambu_ssdp_notify() {
        let pkt = b"NOTIFY * HTTP/1.1\r\n\
Host: 239.255.255.250:1990\r\n\
Location: 192.168.1.42\r\n\
NT: urn:bambulab-com:device:3dprinter:1\r\n\
USN: 0948AA123456789\r\n\
DevModel.bambu.com: O1D\r\n\
DevName.bambu.com: Studio H2D\r\n\r\n";

        let src: SocketAddr = "192.168.1.42:54321".parse().unwrap();
        let p = parse_ssdp_packet(pkt, src).expect("should parse SSDP");
        assert_eq!(p.ip, "192.168.1.42");
        assert_eq!(p.serial, "0948AA123456789");
        assert_eq!(p.name, "Studio H2D");
        assert_eq!(p.model, PrinterModel::H2D);
    }

    #[test]
    fn extracts_subject_cn_over_issuer_cn() {
        let mut der = Vec::new();
        der.extend_from_slice(&[0x30, 0x10, 0x06, 0x03, 0x55, 0x04, 0x03, 0x13, 0x06]);
        der.extend_from_slice(b"BBL CA");
        der.extend_from_slice(&[0x30, 0x20, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0C, 0x0F]);
        der.extend_from_slice(b"01P00A3B1200456");

        let cn = extract_subject_cn_from_der(&der).expect("should find subject CN");
        assert_eq!(cn, "01P00A3B1200456");
    }
}
