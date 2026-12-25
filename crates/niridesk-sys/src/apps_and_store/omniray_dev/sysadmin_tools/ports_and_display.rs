//! Offline TCP/UDP port reference and display aspect/scaling calculator for `omniray_dev`.
//!
//! - **What this module owns**:
//!   - `eval_port_lookup`: Bounded lookup across ~65 common Arch/Linux/web/DB/desktop/container
//!     ports (forward by port number with IANA band classification, or reverse by keyword).
//!   - `eval_display_aspect`: Exact GCD aspect ratio, megapixel count, common resolution tier
//!     labeling, and Wayland fractional-scale logical viewport previews (`1.25×`/`1.5×`/`2×`).
//! - **Explicitly does NOT own**: Math/unit conversions (`omniray_eval/`), live port scanning
//!   (`niridesk_sys::app_store_and_netsec::firewall_ports`), or launcher UI (`niridesk-shell`).
//! - **Safety & anti-hijack invariants**:
//!   - Pure static lookup & arithmetic; zero network calls, zero subprocesses, zero panics.
//!   - Callers require `<cmd> <non-empty arg>` so bare words (`port`, `ports`, `aspect`, `res`)
//!     never hijack desktop app search.

use crate::apps_and_store::omniray_eval::OmniEvalResult;

const MAX_PORT_QUERY_BYTES: usize = 64;
const MAX_ASPECT_QUERY_BYTES: usize = 48;
const MAX_DIMENSION_PX: u32 = 32_768;

/// Static curated port table: `(port, proto, name, description)`.
const WELL_KNOWN_PORTS: &[(u16, &str, &str, &str)] = &[
    (20, "TCP", "FTP-Data", "File Transfer Protocol data channel"),
    (21, "TCP", "FTP", "File Transfer Protocol control"),
    (22, "TCP", "SSH", "Secure Shell remote login & SFTP"),
    (23, "TCP", "Telnet", "Unencrypted remote terminal (legacy)"),
    (25, "TCP", "SMTP", "Simple Mail Transfer Protocol relay"),
    (53, "TCP/UDP", "DNS", "Domain Name System resolver"),
    (67, "UDP", "DHCP-Server", "Dynamic Host Configuration server"),
    (68, "UDP", "DHCP-Client", "Dynamic Host Configuration client"),
    (69, "UDP", "TFTP", "Trivial File Transfer Protocol / PXE"),
    (80, "TCP", "HTTP", "Hypertext Transfer Protocol (plaintext)"),
    (110, "TCP", "POP3", "Post Office Protocol mail retrieval"),
    (123, "UDP", "NTP", "Network Time Protocol clock sync"),
    (143, "TCP", "IMAP", "Internet Message Access Protocol"),
    (161, "UDP", "SNMP", "Simple Network Management Protocol"),
    (389, "TCP", "LDAP", "Lightweight Directory Access Protocol"),
    (443, "TCP/UDP", "HTTPS", "HTTP over TLS / HTTP/3 QUIC"),
    (445, "TCP", "SMB", "Server Message Block / Samba CIFS"),
    (465, "TCP", "SMTPS", "SMTP over implicit TLS"),
    (514, "UDP", "Syslog", "System logging protocol"),
    (548, "TCP", "AFP", "Apple Filing Protocol"),
    (587, "TCP", "SMTP-Submit", "Mail submission with STARTTLS"),
    (631, "TCP", "CUPS IPP", "Internet Printing Protocol daemon"),
    (636, "TCP", "LDAPS", "LDAP over TLS"),
    (853, "TCP/UDP", "DoT/DoQ", "DNS over TLS / DNS over QUIC"),
    (873, "TCP", "rsync", "Incremental file sync daemon"),
    (993, "TCP", "IMAPS", "IMAP over implicit TLS"),
    (995, "TCP", "POP3S", "POP3 over implicit TLS"),
    (1080, "TCP/UDP", "SOCKS5", "SOCKS proxy tunnel"),
    (1194, "UDP/TCP", "OpenVPN", "OpenVPN encrypted tunnel"),
    (1433, "TCP", "MSSQL", "Microsoft SQL Server"),
    (1883, "TCP", "MQTT", "IoT message broker (plaintext)"),
    (2049, "TCP/UDP", "NFS", "Network File System"),
    (2375, "TCP", "Docker", "Docker daemon API (unencrypted)"),
    (2376, "TCP", "Docker-TLS", "Docker daemon API over TLS"),
    (3000, "TCP", "Dev-HTTP", "Common Node/Rails/Grafana dev server"),
    (3306, "TCP", "MySQL", "MySQL / MariaDB database server"),
    (3389, "TCP/UDP", "RDP", "Remote Desktop Protocol"),
    (4369, "TCP", "EPMD", "Erlang Port Mapper Daemon"),
    (5000, "TCP", "Dev/Registry", "Flask / Docker Registry default port"),
    (5173, "TCP", "Vite", "Vite frontend dev server"),
    (5353, "UDP", "mDNS", "Multicast DNS / Avahi local discovery"),
    (5432, "TCP", "PostgreSQL", "PostgreSQL relational database"),
    (5672, "TCP", "AMQP", "RabbitMQ / AMQP message broker"),
    (5900, "TCP", "VNC", "Virtual Network Computing framebuffer"),
    (6000, "TCP", "X11", "X Window System display server (:0)"),
    (6379, "TCP", "Redis", "Redis / Valkey in-memory store"),
    (6443, "TCP", "Kubernetes", "Kubernetes API server (TLS)"),
    (6600, "TCP", "MPD", "Music Player Daemon control"),
    (6697, "TCP", "IRC-TLS", "Internet Relay Chat over TLS"),
    (7890, "TCP/UDP", "Proxy", "Common local HTTP/SOCKS proxy (Mihomo)"),
    (8000, "TCP", "HTTP-Alt", "Python/uvicorn/dev HTTP server"),
    (8080, "TCP", "HTTP-Proxy", "Alternate HTTP server or proxy"),
    (8443, "TCP", "HTTPS-Alt", "Alternate HTTPS service port"),
    (8883, "TCP", "MQTTS", "MQTT message broker over TLS"),
    (9000, "TCP", "PHP-FPM/MinIO", "PHP-FPM, SonarQube, or MinIO API"),
    (9090, "TCP", "Prometheus", "Prometheus metrics / Cockpit console"),
    (9100, "TCP", "NodeExporter", "Prometheus host metrics exporter"),
    (9200, "TCP", "Elasticsearch", "Elasticsearch HTTP REST API"),
    (11211, "TCP/UDP", "Memcached", "Distributed memory object cache"),
    (11434, "TCP", "Ollama", "Ollama local LLM HTTP API"),
    (25565, "TCP", "Minecraft", "Minecraft Java Edition server"),
    (27017, "TCP", "MongoDB", "MongoDB document database"),
    (41641, "UDP", "Tailscale", "Tailscale WireGuard direct peer port"),
    (51820, "UDP", "WireGuard", "WireGuard kernel VPN default port"),
];

fn iana_port_band(port: u16) -> &'static str {
    match port {
        1..=1023 => "Well-Known (System)",
        1024..=49_151 => "Registered",
        49_152..=65_535 => "Dynamic / Ephemeral",
        0 => "Reserved",
    }
}

/// Forward lookup by port number (`1..=65535`) or reverse lookup by service keyword (`>= 2` chars).
pub(in crate::apps_and_store::omniray_dev) fn eval_port_lookup(
    query: &str,
) -> Option<OmniEvalResult> {
    if query.is_empty() || query.len() > MAX_PORT_QUERY_BYTES {
        return None;
    }

    if query.bytes().all(|b| b.is_ascii_digit()) {
        let port: u16 = query.parse().ok()?;
        if port == 0 {
            return None;
        }
        let band = iana_port_band(port);
        if let Some((_, proto, name, desc)) =
            WELL_KNOWN_PORTS.iter().find(|(p, _, _, _)| *p == port)
        {
            return Some(OmniEvalResult {
                primary_output: format!("{port}/{proto} · {name}"),
                subtitle: format!("IANA {band} · {desc}"),
                color: None,
            });
        }
        return Some(OmniEvalResult {
            primary_output: format!("Port {port}"),
            subtitle: format!("IANA {band} port (unlisted in quick table)"),
            color: None,
        });
    }

    if query.len() < 2 {
        return None;
    }
    let needle = query.to_ascii_lowercase();
    let matched = WELL_KNOWN_PORTS
        .iter()
        .find(|(_, _, name, _)| name.to_ascii_lowercase() == needle)
        .or_else(|| {
            WELL_KNOWN_PORTS
                .iter()
                .find(|(_, _, name, _)| name.to_ascii_lowercase().starts_with(&needle))
        })
        .or_else(|| {
            WELL_KNOWN_PORTS.iter().find(|(_, _, name, desc)| {
                name.to_ascii_lowercase().contains(&needle)
                    || desc.to_ascii_lowercase().contains(&needle)
            })
        })?;

    let (port, proto, name, desc) = *matched;
    let band = iana_port_band(port);
    Some(OmniEvalResult {
        primary_output: format!("{port}/{proto} · {name}"),
        subtitle: format!("IANA {band} · {desc}"),
        color: None,
    })
}

fn gcd_u32(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a.max(1)
}

fn resolution_tier_label(w: u32, h: u32) -> Option<&'static str> {
    match (w, h) {
        (1920, 1080) => Some("FHD"),
        (2560, 1080) => Some("UWFHD"),
        (2560, 1440) => Some("QHD"),
        (2560, 1600) => Some("WQXGA"),
        (3440, 1440) => Some("UWQHD"),
        (3840, 1600) => Some("UWQHD+"),
        (3840, 2160) => Some("4K UHD"),
        (5120, 1440) => Some("DQHD"),
        (5120, 2160) => Some("5K2K"),
        (5120, 2880) => Some("5K"),
        (6016, 3384) => Some("6K"),
        (7680, 4320) => Some("8K UHD"),
        _ => None,
    }
}

fn parse_dimensions_pair(raw: &str) -> Option<(u32, u32)> {
    let sep_idx = raw.find(['x', 'X', '×'])?;
    let sep_len = raw[sep_idx..].chars().next()?.len_utf8();
    let w_str = raw[..sep_idx].trim();
    let h_str = raw[sep_idx + sep_len..].trim();
    if w_str.is_empty()
        || h_str.is_empty()
        || !w_str.bytes().all(|b| b.is_ascii_digit())
        || !h_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let w: u32 = w_str.parse().ok()?;
    let h: u32 = h_str.parse().ok()?;
    if w == 0 || h == 0 || w > MAX_DIMENSION_PX || h > MAX_DIMENSION_PX {
        return None;
    }
    Some((w, h))
}

/// Exact GCD aspect ratio, megapixel count, and Wayland fractional-scale logical previews.
pub(in crate::apps_and_store::omniray_dev) fn eval_display_aspect(
    query: &str,
) -> Option<OmniEvalResult> {
    if query.is_empty() || query.len() > MAX_ASPECT_QUERY_BYTES {
        return None;
    }
    let (w, h) = parse_dimensions_pair(query)?;
    let g = gcd_u32(w, h);
    let (rw, rh) = match (w / g, h / g) {
        // Display convention expresses reduced `8:5` panels (e.g. 2560×1600) as `16:10`.
        (8, 5) => (16, 10),
        pair => pair,
    };
    let mp = (w as f64 * h as f64) / 1_000_000.0;

    let primary_output = match resolution_tier_label(w, h) {
        Some(tier) => format!("{rw}:{rh} · {mp:.2} MP ({tier})"),
        None => format!("{rw}:{rh} · {mp:.2} MP"),
    };

    let s125_w = (w as f64 / 1.25).round() as u32;
    let s125_h = (h as f64 / 1.25).round() as u32;
    let s150_w = (w as f64 / 1.5).round() as u32;
    let s150_h = (h as f64 / 1.5).round() as u32;
    let s200_w = (w as f64 / 2.0).round() as u32;
    let s200_h = (h as f64 / 2.0).round() as u32;

    Some(OmniEvalResult {
        primary_output,
        subtitle: format!(
            "{w}×{h} · 1.25× {s125_w}×{s125_h} · 1.5× {s150_w}×{s150_h} · 2× {s200_w}×{s200_h}"
        ),
        color: None,
    })
}
