use std::{
    fs,
    io::{self, ErrorKind, Read, Write},
    net::{Ipv4Addr, Shutdown, SocketAddr, SocketAddrV4, TcpStream, UdpSocket},
    process::Command,
    thread,
    time::{Duration, Instant},
};
use serde::Serialize;
use tauri::{Emitter, Manager};

const RUIDA_ACK_OK: u8 = 0xCC;
const RUIDA_ACK_ALT: u8 = 0xC6;
const RUIDA_NAK_CHECKSUM: u8 = 0xCF;
const RUIDA_NAK_ALT: u8 = 0x46;
const RUIDA_MAGIC: u8 = 0x88;
const RUIDA_MAGIC_ALT: u8 = 0x11;
const MAX_RETRIES_PER_PACKET: usize = 4;
const PACKET_READ_TIMEOUT_MS: u64 = 1500;
const PROBE_UDP_TIMEOUT_MS: u64 = 750;
const TCP_CONNECT_TIMEOUT_MS: u64 = 1500;
const PROBE_TCP_READ_TIMEOUT_MS: u64 = 1200;

#[derive(Serialize, Clone)]
pub struct RuidaUploadProgress {
    pub current_packet: usize,
    pub total_packets: usize,
    pub percent: u8,
    pub bytes_sent: usize,
    pub total_bytes: usize,
    pub retries: usize,
}

#[derive(Serialize)]
pub struct RuidaUploadResponse {
    pub success: bool,
    pub packets_sent: usize,
    pub bytes_sent: usize,
    pub retries: usize,
    pub elapsed_ms: u64,
    pub used_local_port_40200: bool,
    pub transport_mode: String,
    pub remote_endpoint: String,
    pub message: String,
}

#[derive(Serialize)]
pub struct OpenLightBurnResponse {
    pub saved_path: String,
    pub launched_lightburn: bool,
    pub message: String,
}

#[derive(Serialize)]
pub struct RuidaProbeResponse {
    pub reachable: bool,
    pub ping_ok: bool,
    pub udp_handshake_ok: bool,
    pub transport_mode: Option<String>,
    pub controller_reply_hex: Option<String>,
    pub latency_ms: Option<u64>,
    pub ip: String,
    pub port: u16,
    pub local_port_40200_free: bool,
    pub message: String,
}

#[derive(Serialize)]
pub struct RuidaMachineStatus {
    pub reachable: bool,
    pub is_running: bool,
    pub is_paused: bool,
    pub is_framing: bool,
    pub state_bits: u32,
    pub raw_reply_hex: Option<String>,
    pub transport_mode: Option<String>,
    pub latency_ms: Option<u64>,
}

#[derive(Serialize)]
pub struct RuidaControllerFile {
    pub index: u32,
    pub name: String,
}

#[derive(Serialize)]
pub struct RuidaFilesListResponse {
    pub reachable: bool,
    pub files: Vec<RuidaControllerFile>,
}

#[derive(Serialize)]
pub struct RuidaMotionParamsResponse {
    pub calibrated: bool,
    pub idle_speed_mm_s: Option<f64>,
    pub idle_accel_mm_s2: Option<f64>,
    pub max_speed_x_mm_s: Option<f64>,
    pub max_speed_y_mm_s: Option<f64>,
    pub cut_accel_x_mm_s2: Option<f64>,
    pub cut_accel_y_mm_s2: Option<f64>,
    pub scan_accel_x_mm_s2: Option<f64>,
    pub scan_accel_y_mm_s2: Option<f64>,
    pub speed_factor: Option<f64>,
}

#[derive(Serialize)]
pub struct RuidaRotaryTelemetryResponse {
    pub reachable: bool,
    pub transport_mode: Option<String>,
    pub latency_ms: Option<u64>,
    pub state_bits: u32,
    pub is_running: bool,
    pub is_paused: bool,
    pub is_framing: bool,
    pub max_speed_x_mm_s: Option<f64>,
    pub max_speed_y_mm_s: Option<f64>,
    pub cut_accel_x_mm_s2: Option<f64>,
    pub cut_accel_y_mm_s2: Option<f64>,
    pub scan_accel_y_mm_s2: Option<f64>,
    pub idle_speed_mm_s: Option<f64>,
    pub speed_factor: Option<f64>,
    pub y_step_register_raw: Option<u32>,
    pub u_step_register_raw: Option<u32>,
    pub axis_flags_raw: Option<u32>,
    pub files_count: u32,
    pub rotary_file_names: Vec<String>,
}

fn parse_ipv4(ip_str: &str) -> Result<Ipv4Addr, String> {
    ip_str
        .trim()
        .parse::<Ipv4Addr>()
        .map_err(|_| format!("Dirección IPv4 inválida: '{ip_str}'. Ejemplo válido: 192.168.0.195"))
}

fn scramble_ruida_byte(raw: u8, magic: u8) -> u8 {
    let swapped = (raw & 0x7e) | ((raw >> 7) & 0x01) | ((raw & 0x01) << 7);
    let xored = swapped ^ magic;
    xored.wrapping_add(1)
}

fn unscramble_ruida_byte(scrambled: u8, magic: u8) -> u8 {
    let dec = scrambled.wrapping_sub(1);
    let xored = dec ^ magic;
    (xored & 0x7e) | ((xored >> 7) & 0x01) | ((xored & 0x01) << 7)
}

/// Decodifica una respuesta Ruida `DA 01 <reg_hi> <reg_lo> b4 b5 b6 b7 b8` (entero 35-bit Big-Endian),
/// tolerando ACK inicial (0xC6/0xCC) y/o checksum UDP de 2 bytes.
fn decode_ruida_da01_register_reply(
    raw_wire: &[u8],
    reg_hi: u8,
    reg_lo: u8,
    magic: u8,
) -> Option<u32> {
    let mut candidates: Vec<&[u8]> = Vec::new();
    candidates.push(raw_wire);
    if raw_wire.len() > 1 && is_ruida_ack(raw_wire[0]) {
        candidates.push(&raw_wire[1..]);
    }
    if raw_wire.len() > 2 {
        candidates.push(&raw_wire[2..]);
    }
    if raw_wire.len() > 3 && is_ruida_ack(raw_wire[2]) {
        candidates.push(&raw_wire[3..]);
    }

    for slice in candidates {
        if slice.len() < 9 {
            continue;
        }
        for start in 0..=(slice.len() - 9) {
            let unscrambled: Vec<u8> = slice[start..start + 9]
                .iter()
                .map(|&b| unscramble_ruida_byte(b, magic))
                .collect();
            if unscrambled[0] == 0xDA
                && unscrambled[1] == 0x01
                && unscrambled[2] == reg_hi
                && unscrambled[3] == reg_lo
            {
                let b4 = (unscrambled[4] & 0x7f) as u32;
                let b5 = (unscrambled[5] & 0x7f) as u32;
                let b6 = (unscrambled[6] & 0x7f) as u32;
                let b7 = (unscrambled[7] & 0x7f) as u32;
                let b8 = (unscrambled[8] & 0x7f) as u32;
                return Some((b4 << 28) | (b5 << 21) | (b6 << 14) | (b7 << 7) | b8);
            }
        }
    }
    None
}

fn decode_ruida_states_reply(raw_wire: &[u8], magic: u8) -> Option<u32> {
    decode_ruida_da01_register_reply(raw_wire, 0x04, 0x00, magic)
}

/// Parsea nombres ASCII de archivos desde un bloque de respuesta `E5 0A` (records de 32 bytes tras cabecera de 2 bytes).
fn parse_ruida_e50a_file_records(raw_wire: &[u8], start_index: u32, magic: u8) -> Vec<RuidaControllerFile> {
    let mut start_off = 0usize;
    if raw_wire.len() > 1 && is_ruida_ack(raw_wire[0]) {
        start_off = 1;
    }
    let payload = &raw_wire[start_off..];
    if payload.len() < 4 {
        return Vec::new();
    }
    let mut unscrambled: Vec<u8> = payload
        .iter()
        .map(|&b| unscramble_ruida_byte(b, magic))
        .collect();
    // Cabecera estándar LightBurn GetResponseFilename remueve 2 bytes (`E5 0A` o similar) si está presente
    if unscrambled.len() > 2 && (unscrambled[0] == 0xE5 || unscrambled[0] == 0xDA) {
        unscrambled.drain(0..2);
    }

    let mut files = Vec::new();
    for (idx_offset, chunk) in unscrambled.chunks(32).enumerate() {
        if chunk.len() < 16 {
            continue;
        }
        // Extraer nombre C-string limpio dentro de los primeros ~20..32 bytes del registro
        let candidate_slice = if chunk.len() > 12 { &chunk[..] } else { chunk };
        let mut best_name = String::new();
        let mut cur = String::new();
        for &b in candidate_slice {
            if b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.' {
                cur.push(b as char);
            } else {
                if cur.len() > best_name.len() && cur.chars().any(|c| c.is_ascii_alphabetic()) {
                    best_name = cur.clone();
                }
                cur.clear();
            }
        }
        if cur.len() > best_name.len() && cur.chars().any(|c| c.is_ascii_alphabetic()) {
            best_name = cur;
        }
        let trimmed = best_name.trim().to_string();
        if !trimmed.is_empty() {
            files.push(RuidaControllerFile {
                index: start_index + idx_offset as u32,
                name: trimmed,
            });
        }
    }
    files
}

fn build_checksum_udp_packet(scrambled_payload: &[u8]) -> Vec<u8> {
    let checksum: u16 = scrambled_payload
        .iter()
        .fold(0u16, |acc, &b| acc.wrapping_add(b as u16));
    let mut pkt = Vec::with_capacity(scrambled_payload.len() + 2);
    pkt.extend_from_slice(&checksum.to_be_bytes());
    pkt.extend_from_slice(scrambled_payload);
    pkt
}

/// Construye un paquete de consulta de solo lectura Ruida con `magic` configurable
/// sin comandos de movimiento ni disparo láser.
fn build_safe_ruida_probe_packet_with(raw_query: &[u8], magic: u8) -> Vec<u8> {
    let scrambled: Vec<u8> = raw_query
        .iter()
        .map(|&b| scramble_ruida_byte(b, magic))
        .collect();
    build_checksum_udp_packet(&scrambled)
}

#[cfg(test)]
fn build_safe_ruida_probe_packet() -> Vec<u8> {
    build_safe_ruida_probe_packet_with(&[0xDAu8, 0x00, 0x05, 0x7E], RUIDA_MAGIC)
}

fn bind_ruida_socket() -> Result<(UdpSocket, bool), String> {
    match UdpSocket::bind("0.0.0.0:40200") {
        Ok(sock) => Ok((sock, true)),
        Err(_) => {
            let sock = UdpSocket::bind("0.0.0.0:0")
                .map_err(|e| format!("No se pudo abrir el socket UDP local: {e}"))?;
            Ok((sock, false))
        }
    }
}

fn drain_stale_datagrams(socket: &UdpSocket) {
    let _ = socket.set_nonblocking(true);
    let mut junk = [0u8; 256];
    while socket.recv_from(&mut junk).is_ok() {}
    let _ = socket.set_nonblocking(false);
}

fn recv_from_expected_ip(
    socket: &UdpSocket,
    expected_ip: Ipv4Addr,
    buf: &mut [u8],
    deadline: Duration,
) -> Result<(usize, SocketAddr), String> {
    let start = Instant::now();
    loop {
        let elapsed = start.elapsed();
        if elapsed >= deadline {
            return Err("Timeout esperando respuesta UDP de la controladora Ruida.".into());
        }
        let remaining = deadline.saturating_sub(elapsed);
        let _ = socket.set_read_timeout(Some(remaining.max(Duration::from_millis(50))));
        match socket.recv_from(buf) {
            Ok((n, src)) => {
                if n > 0 && src.ip() == std::net::IpAddr::V4(expected_ip) {
                    return Ok((n, src));
                }
            }
            Err(e) => return Err(format!("{e}")),
        }
    }
}

fn extract_verified_payload(pkt: &[u8], idx: usize) -> Result<&[u8], String> {
    if pkt.len() < 3 {
        return Err(format!("Paquete #{} demasiado corto.", idx + 1));
    }
    let expected_checksum = u16::from_be_bytes([pkt[0], pkt[1]]);
    let payload = &pkt[2..];
    let actual_checksum: u16 = payload
        .iter()
        .fold(0u16, |acc, &b| acc.wrapping_add(b as u16));
    if expected_checksum != actual_checksum {
        return Err(format!(
            "Checksum Ruida inválido en paquete #{} (esperado 0x{expected_checksum:04X}, real 0x{actual_checksum:04X}).",
            idx + 1
        ));
    }
    Ok(payload)
}

fn try_connect_ruida_tcp(
    target_ip: Ipv4Addr,
    port: u16,
    timeout_ms: u64,
) -> Result<TcpStream, io::Error> {
    let addr = SocketAddr::V4(SocketAddrV4::new(target_ip, port));
    let stream = TcpStream::connect_timeout(&addr, Duration::from_millis(timeout_ms))?;
    let _ = stream.set_nodelay(true);
    let _ = stream.set_write_timeout(Some(Duration::from_millis(2000)));
    let _ = stream.set_read_timeout(Some(Duration::from_millis(PACKET_READ_TIMEOUT_MS)));
    Ok(stream)
}

fn is_ruida_ack(b: u8) -> bool {
    b == RUIDA_ACK_OK || b == RUIDA_ACK_ALT
}

fn is_ruida_nak(b: u8) -> bool {
    b == RUIDA_NAK_CHECKSUM || b == RUIDA_NAK_ALT
}

fn is_macos_permission_error(err: &str) -> bool {
    let lower = err.to_lowercase();
    lower.contains("permitted")
        || lower.contains("eperm")
        || lower.contains("eacces")
        || lower.contains("os error 1")
}

fn format_hex_preview(bytes: &[u8]) -> String {
    bytes
        .iter()
        .take(12)
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn build_safe_tcp_probe_payload(raw_query: &[u8], magic: u8) -> Vec<u8> {
    raw_query
        .iter()
        .map(|&b| scramble_ruida_byte(b, magic))
        .collect()
}

/// Envía paquetes Ruida sobre TCP (`RDC8445S / LightBurn TCP_PK`, puerto 50200):
/// valida el checksum de entrada, quita los 2 bytes UDP del encabezado checksum
/// y transmite la carga ofuscada pura por TCP esperando ACK 0xC6/0xCC por chunk.
fn upload_packets_tcp_internal<F>(
    target_ip: Ipv4Addr,
    port: u16,
    packets: &[Vec<u8>],
    stream: &mut TcpStream,
    mut on_progress: F,
) -> Result<RuidaUploadResponse, String>
where
    F: FnMut(RuidaUploadProgress),
{
    if port == 0 {
        return Err("El puerto TCP/UDP de la Ruida debe ser mayor a 0 (estándar: 50200).".into());
    }
    if packets.is_empty() {
        return Err("No hay paquetes Ruida para enviar.".into());
    }

    let remote_addr = SocketAddr::V4(SocketAddrV4::new(target_ip, port));
    let _ = stream.set_nodelay(true);
    stream
        .set_write_timeout(Some(Duration::from_millis(2000)))
        .map_err(|e| format!("Error al configurar timeout de escritura TCP: {e}"))?;
    stream
        .set_read_timeout(Some(Duration::from_millis(PACKET_READ_TIMEOUT_MS)))
        .map_err(|e| format!("Error al configurar timeout de lectura TCP: {e}"))?;

    let total_packets = packets.len();
    let payloads: Vec<&[u8]> = packets
        .iter()
        .enumerate()
        .map(|(i, p)| extract_verified_payload(p, i))
        .collect::<Result<Vec<_>, _>>()?;
    let total_bytes: usize = payloads.iter().map(|p| p.len()).sum();

    let mut packets_sent = 0usize;
    let mut bytes_sent = 0usize;
    let mut retries = 0usize;
    let mut ack_buf = [0u8; 32];
    let started = Instant::now();

    for (idx, payload) in payloads.iter().enumerate() {
        let mut packet_accepted = false;
        let mut last_err = String::new();

        for attempt in 0..MAX_RETRIES_PER_PACKET {
            if attempt > 0 {
                retries += 1;
                thread::sleep(Duration::from_millis(30));
            }

            if let Err(e) = stream.write_all(payload).and_then(|_| stream.flush()) {
                last_err = format!(
                    "Error de red TCP al enviar paquete #{} a {}: {e}",
                    idx + 1,
                    remote_addr
                );
                if matches!(
                    e.kind(),
                    ErrorKind::BrokenPipe | ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
                ) {
                    if let Ok(new_stream) = try_connect_ruida_tcp(target_ip, port, TCP_CONNECT_TIMEOUT_MS) {
                        *stream = new_stream;
                    }
                }
                continue;
            }

            match stream.read(&mut ack_buf) {
                Ok(n) if n > 0 => {
                    let ack = ack_buf[0];
                    if is_ruida_ack(ack) {
                        packet_accepted = true;
                        break;
                    }
                    if is_ruida_nak(ack) {
                        last_err = format!(
                            "La controladora Ruida devolvió NAK 0x{:02X} en el paquete #{} (error de trama o memoria llena).",
                            ack,
                            idx + 1
                        );
                        continue;
                    }
                    last_err = format!(
                        "Respuesta TCP inesperada 0x{:02X} de Ruida en paquete #{}.",
                        ack,
                        idx + 1
                    );
                }
                Ok(_) => {
                    last_err = format!(
                        "La Vank 9060 cerró el socket TCP sin confirmar paquete #{}.",
                        idx + 1
                    );
                }
                Err(e) => {
                    last_err = format!(
                        "Sin respuesta TCP de la Vank 9060 en {} (paquete #{}, intento {}/{}): {}",
                        remote_addr,
                        idx + 1,
                        attempt + 1,
                        MAX_RETRIES_PER_PACKET,
                        e
                    );
                }
            }
        }

        if !packet_accepted {
            return Err(format!(
                "{last_err} Verificá que la máquina esté encendida, con permiso 'Red local' activo en macOS y LightBurn cerrado."
            ));
        }

        packets_sent += 1;
        bytes_sent += payload.len();
        let percent = ((packets_sent * 100) / total_packets).min(100) as u8;
        on_progress(RuidaUploadProgress {
            current_packet: packets_sent,
            total_packets,
            percent,
            bytes_sent,
            total_bytes,
            retries,
        });
    }

    let _ = stream.shutdown(Shutdown::Both);
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let retry_note = if retries > 0 {
        format!(" · {retries} reintento(s) recuperado(s)")
    } else {
        String::new()
    };

    Ok(RuidaUploadResponse {
        success: true,
        packets_sent,
        bytes_sent,
        retries,
        elapsed_ms,
        used_local_port_40200: false,
        transport_mode: "TCP (RDC8445S)".into(),
        remote_endpoint: remote_addr.to_string(),
        message: format!(
            "✓ Trabajo cargado en la Vank 9060 por TCP RDC8445S ({packets_sent} paquetes, {bytes_sent} bytes en {elapsed_ms} ms{retry_note}). Verificá el encuadre (FRAME) antes de darle Start."
        ),
    })
}

fn upload_packets_internal<F>(
    target_ip: Ipv4Addr,
    port: u16,
    packets: &[Vec<u8>],
    socket: &UdpSocket,
    used_local_port_40200: bool,
    mut on_progress: F,
) -> Result<RuidaUploadResponse, String>
where
    F: FnMut(RuidaUploadProgress),
{
    if port == 0 {
        return Err("El puerto UDP de la Ruida debe ser mayor a 0 (estándar: 50200).".into());
    }
    if packets.is_empty() {
        return Err("No hay paquetes Ruida para enviar.".into());
    }

    let remote_addr = SocketAddr::V4(SocketAddrV4::new(target_ip, port));
    socket
        .set_write_timeout(Some(Duration::from_millis(2000)))
        .map_err(|e| format!("Error al configurar timeout de escritura UDP: {e}"))?;

    drain_stale_datagrams(socket);

    let total_packets = packets.len();
    let total_bytes: usize = packets.iter().map(|p| p.len()).sum();
    let mut packets_sent = 0usize;
    let mut bytes_sent = 0usize;
    let mut retries = 0usize;
    let mut ack_buf = [0u8; 32];
    let started = Instant::now();

    for (idx, pkt) in packets.iter().enumerate() {
        if pkt.len() < 3 {
            return Err(format!("Paquete #{} demasiado corto.", idx + 1));
        }

        let mut packet_accepted = false;
        let mut last_err = String::new();

        for attempt in 0..MAX_RETRIES_PER_PACKET {
            if attempt > 0 {
                retries += 1;
                thread::sleep(Duration::from_millis(25));
            }

            if let Err(e) = socket.send_to(pkt, remote_addr) {
                last_err = format!(
                    "Error de red al enviar paquete #{} a {}: {e}",
                    idx + 1,
                    remote_addr
                );
                continue;
            }

            match recv_from_expected_ip(
                socket,
                target_ip,
                &mut ack_buf,
                Duration::from_millis(PACKET_READ_TIMEOUT_MS),
            ) {
                Ok((n, _)) if n > 0 => {
                    let ack = ack_buf[0];
                    if ack == RUIDA_ACK_OK || ack == RUIDA_ACK_ALT {
                        packet_accepted = true;
                        break;
                    }
                    if ack == RUIDA_NAK_CHECKSUM || ack == RUIDA_NAK_ALT {
                        last_err = format!(
                            "La controladora Ruida devolvió NAK 0x{:02X} en el paquete #{} (error de checksum o memoria llena).",
                            ack,
                            idx + 1
                        );
                        continue;
                    }
                    // Otro código de respuesta válido pero no estándar: avisar como error tras reintentar
                    last_err = format!(
                        "Respuesta inesperada 0x{:02X} de Ruida en paquete #{}.",
                        ack,
                        idx + 1
                    );
                }
                Ok(_) => {
                    last_err = format!("Respuesta vacía en paquete #{}.", idx + 1);
                }
                Err(e) => {
                    last_err = format!(
                        "Sin respuesta de la Vank 9060 en {} (paquete #{}, intento {}/{}): {}",
                        remote_addr,
                        idx + 1,
                        attempt + 1,
                        MAX_RETRIES_PER_PACKET,
                        e
                    );
                }
            }
        }

        if !packet_accepted {
            return Err(format!(
                "{last_err} Verificá que la máquina esté encendida, en la misma red LAN/Wi-Fi y con el puerto 40200 libre (cerrá LightBurn si está abierto)."
            ));
        }

        packets_sent += 1;
        bytes_sent += pkt.len();
        let percent = ((packets_sent * 100) / total_packets).min(100) as u8;
        on_progress(RuidaUploadProgress {
            current_packet: packets_sent,
            total_packets,
            percent,
            bytes_sent,
            total_bytes,
            retries,
        });
    }

    let elapsed_ms = started.elapsed().as_millis() as u64;
    let retry_note = if retries > 0 {
        format!(" · {retries} reintento(s) recuperado(s)")
    } else {
        String::new()
    };

    Ok(RuidaUploadResponse {
        success: true,
        packets_sent,
        bytes_sent,
        retries,
        elapsed_ms,
        used_local_port_40200,
        transport_mode: "UDP (50200↔40200)".into(),
        remote_endpoint: remote_addr.to_string(),
        message: format!(
            "✓ Trabajo cargado en memoria de la Vank 9060 ({packets_sent} paquetes, {bytes_sent} bytes en {elapsed_ms} ms{retry_note}). Verificá el encuadre (FRAME) antes de darle Start."
        ),
    })
}

struct TcpProbeOutcome {
    tcp_connected: bool,
    handshake_ok: bool,
    reply_hex: Option<String>,
    latency_ms: Option<u64>,
    os_error: Option<String>,
}

fn probe_tcp_handshake_internal(target_ip: Ipv4Addr, port: u16) -> TcpProbeOutcome {
    let connect_started = Instant::now();
    let mut stream = match try_connect_ruida_tcp(target_ip, port, TCP_CONNECT_TIMEOUT_MS) {
        Ok(s) => s,
        Err(e) => {
            return TcpProbeOutcome {
                tcp_connected: false,
                handshake_ok: false,
                reply_hex: None,
                latency_ms: None,
                os_error: Some(format!("{e}")),
            };
        }
    };

    let _ = stream.set_read_timeout(Some(Duration::from_millis(PROBE_TCP_READ_TIMEOUT_MS)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(1000)));

    let queries: [(&[u8], u8); 5] = [
        (&[0xDA, 0x00, 0x05, 0x7E], RUIDA_MAGIC),
        (&[0xDA, 0x00, 0x04, 0x01], RUIDA_MAGIC),
        (&[0xDA, 0x00, 0x04, 0x05], RUIDA_MAGIC),
        (&[0xCE], RUIDA_MAGIC),
        (&[0xDA, 0x00, 0x05, 0x7E], RUIDA_MAGIC_ALT),
    ];

    let mut buf = [0u8; 64];
    let mut last_error: Option<String> = None;

    for (raw_query, magic) in queries {
        let payload = build_safe_tcp_probe_payload(raw_query, magic);
        let started = Instant::now();
        if let Err(e) = stream.write_all(&payload).and_then(|_| stream.flush()) {
            last_error = Some(format!("{e}"));
            if matches!(
                e.kind(),
                ErrorKind::BrokenPipe | ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
            ) {
                if let Ok(reconnected) = try_connect_ruida_tcp(target_ip, port, TCP_CONNECT_TIMEOUT_MS) {
                    stream = reconnected;
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(PROBE_TCP_READ_TIMEOUT_MS)));
                }
            }
            continue;
        }

        match stream.read(&mut buf) {
            Ok(n) if n > 0 => {
                let latency_ms = started
                    .elapsed()
                    .as_millis()
                    .max(connect_started.elapsed().as_millis().min(1)) as u64;
                // Si llegó solo el ACK 0xC6, damos una breve ventana para capturar los bytes DA 01 siguientes si vinieron aparte
                let mut total_n = n;
                if total_n == 1 && total_n < buf.len() {
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(60)));
                    if let Ok(extra) = stream.read(&mut buf[total_n..]) {
                        total_n += extra;
                    }
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(PROBE_TCP_READ_TIMEOUT_MS)));
                }

                // Ignorar NAK puro si no hubo ACK, probar siguiente consulta
                if total_n == 1 && is_ruida_nak(buf[0]) {
                    last_error = Some(format!("Controladora devolvió NAK 0x{:02X}", buf[0]));
                    continue;
                }

                let _ = stream.shutdown(Shutdown::Both);
                return TcpProbeOutcome {
                    tcp_connected: true,
                    handshake_ok: true,
                    reply_hex: Some(format_hex_preview(&buf[..total_n])),
                    latency_ms: Some(latency_ms),
                    os_error: None,
                };
            }
            Ok(_) => {
                last_error = Some("Socket TCP cerrado por la controladora sin respuesta.".into());
            }
            Err(e) => {
                last_error = Some(format!("{e}"));
            }
        }
    }

    let _ = stream.shutdown(Shutdown::Both);
    TcpProbeOutcome {
        tcp_connected: true,
        handshake_ok: false,
        reply_hex: None,
        latency_ms: Some(connect_started.elapsed().as_millis() as u64),
        os_error: last_error,
    }
}

fn probe_udp_handshake_internal(
    target_ip: Ipv4Addr,
    port: u16,
    socket: &UdpSocket,
) -> (bool, Option<String>, Option<u64>, Option<String>) {
    let remote_addr = SocketAddr::V4(SocketAddrV4::new(target_ip, port));
    let _ = socket.set_write_timeout(Some(Duration::from_millis(500)));

    // Consultas seguras de solo lectura (DA 00 ...): estado IO, ID de placa, archivos guardados y magic alterno
    let queries: [([u8; 4], u8); 4] = [
        ([0xDA, 0x00, 0x05, 0x7E], RUIDA_MAGIC),
        ([0xDA, 0x00, 0x04, 0x01], RUIDA_MAGIC),
        ([0xDA, 0x00, 0x04, 0x05], RUIDA_MAGIC),
        ([0xDA, 0x00, 0x05, 0x7E], RUIDA_MAGIC_ALT),
    ];

    let mut buf = [0u8; 64];
    let mut last_os_error: Option<String> = None;

    for (raw_query, magic) in queries {
        let query = build_safe_ruida_probe_packet_with(&raw_query, magic);
        drain_stale_datagrams(socket);
        let started = Instant::now();
        if let Err(e) = socket.send_to(&query, remote_addr) {
            last_os_error = Some(format!("{e}"));
            continue;
        }

        match recv_from_expected_ip(
            socket,
            target_ip,
            &mut buf,
            Duration::from_millis(PROBE_UDP_TIMEOUT_MS),
        ) {
            Ok((n, _)) if n > 0 => {
                let latency_ms = started.elapsed().as_millis() as u64;
                return (true, Some(format_hex_preview(&buf[..n])), Some(latency_ms), None);
            }
            Ok(_) => {}
            Err(e) => {
                last_os_error = Some(e);
            }
        }
    }

    (false, None, None, last_os_error)
}

/// Envía paquetes Ruida pre-compilados y auditados a la controladora Vank 9060 (`192.168.0.195:50200`).
/// Autodetecta TCP Packet (`RDC8445S` / LightBurn `TCP_PK`, quitando los 2 bytes de checksum UDP)
/// o UDP clásico (`50200↔40200`), verificando ACK real (0xC6 / 0xCC) por paquete con reintentos.
#[tauri::command]
pub async fn upload_rd_to_ruida(
    app: tauri::AppHandle,
    ip: String,
    port: u16,
    packets: Vec<Vec<u8>>,
) -> Result<RuidaUploadResponse, String> {
    let target_ip = parse_ipv4(&ip)?;
    if port == 0 {
        return Err("El puerto de la Ruida debe ser mayor a 0 (estándar: 50200).".into());
    }

    tauri::async_runtime::spawn_blocking(move || {
        // 1. Intentar primero TCP Packet (RDC8445S / Vank 9060 escucha TCP en puerto 50200)
        match try_connect_ruida_tcp(target_ip, port, TCP_CONNECT_TIMEOUT_MS) {
            Ok(mut stream) => {
                return upload_packets_tcp_internal(target_ip, port, &packets, &mut stream, |prog| {
                    let _ = app.emit("ruida_upload_progress", &prog);
                });
            }
            Err(e) => {
                let err_str = format!("{e}");
                if is_macos_permission_error(&err_str) {
                    return Err(format!(
                        "macOS bloqueó el acceso de red local hacia {target_ip}:{port}. Habilitá 'Astra Studio' en Ajustes del Sistema → Privacidad y seguridad → Red local."
                    ));
                }
            }
        }

        // 2. Fallback automático a Ruida UDP clásico (RDC6445G/S: 50200↔40200)
        let (socket, used_40200) = bind_ruida_socket()?;
        upload_packets_internal(target_ip, port, &packets, &socket, used_40200, |prog| {
            let _ = app.emit("ruida_upload_progress", &prog);
        })
    })
    .await
    .map_err(|e| format!("Fallo interno de hilo al transmitir a Ruida: {e}"))?
}

/// Guarda el archivo .lbrn2 en Escritorio/Astra grabados logo/<carpeta> y lo abre en LightBurn en macOS.
#[tauri::command]
pub fn open_lbrn2_in_lightburn(
    app: tauri::AppHandle,
    folder_name: String,
    filename: String,
    lbrn2_content: String,
) -> Result<OpenLightBurnResponse, String> {
    let clean_folder = folder_name.trim();
    if clean_folder.is_empty()
        || clean_folder.contains('/')
        || clean_folder.contains('\\')
        || clean_folder.contains("..")
    {
        return Err("Nombre de carpeta inválido.".into());
    }
    let clean_file = filename.trim();
    if clean_file.is_empty()
        || clean_file.contains('/')
        || clean_file.contains('\\')
        || !clean_file.to_lowercase().ends_with(".lbrn2")
    {
        return Err("El archivo debe tener extensión .lbrn2.".into());
    }

    let desktop = app
        .path()
        .desktop_dir()
        .map_err(|e| format!("No se encontró el Escritorio: {e}"))?;
    let target_dir = desktop.join("Astra grabados logo").join(clean_folder);
    fs::create_dir_all(&target_dir)
        .map_err(|e| format!("No se pudo crear la carpeta en el Escritorio: {e}"))?;

    let file_path = target_dir.join(clean_file);
    fs::write(&file_path, lbrn2_content.as_bytes())
        .map_err(|e| format!("No se pudo escribir el archivo .lbrn2: {e}"))?;

    let path_str = file_path.to_string_lossy().into_owned();

    // En macOS intentamos abrir con LightBurn.app o con el manejador predeterminado del sistema
    let launched = Command::new("open")
        .args(["-a", "LightBurn", &path_str])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
        || Command::new("open")
            .arg(&path_str)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);

    let message = if launched {
        format!("Proyecto guardado en {path_str} y enviado a LightBurn.")
    } else {
        format!("Proyecto guardado en {path_str}. Abrilo desde LightBurn.")
    };

    Ok(OpenLightBurnResponse {
        saved_path: path_str,
        launched_lightburn: launched,
        message,
    })
}

/// Verifica conectividad real hacia la Vank 9060:
/// 1) Prueba handshake TCP Packet (`RDC8445S` puerto 50200),
/// 2) Si TCP no está abierto, prueba UDP clásico (`50200↔40200`),
/// 3) Ejecuta ping ICMP diagnóstico sin mover motores ni disparar láser.
#[tauri::command]
pub async fn probe_ruida_connection(ip: String, port: u16) -> Result<RuidaProbeResponse, String> {
    let target_ip = parse_ipv4(&ip)?;
    if port == 0 {
        return Err("El puerto de la Ruida debe ser mayor a 0 (estándar: 50200).".into());
    }

    tauri::async_runtime::spawn_blocking(move || {
        let ip_str = target_ip.to_string();

        // 1. Probar TCP Packet (RDC8445S / LightBurn TCP_PK)
        let tcp_res = probe_tcp_handshake_internal(target_ip, port);

        if tcp_res.handshake_ok {
            let local_port_40200_free = UdpSocket::bind("0.0.0.0:40200").is_ok();
            let reply_note = tcp_res
                .reply_hex
                .as_deref()
                .map(|h| format!(" (resp: {h})"))
                .unwrap_or_default();
            return Ok(RuidaProbeResponse {
                reachable: true,
                ping_ok: true,
                udp_handshake_ok: true,
                transport_mode: Some("TCP (RDC8445S)".into()),
                controller_reply_hex: tcp_res.reply_hex,
                latency_ms: tcp_res.latency_ms,
                ip: ip_str.clone(),
                port,
                local_port_40200_free,
                message: format!(
                    "✓ Vank 9060 online ({ip_str}:{port} · TCP RDC8445S) · Handshake Ruida OK en {} ms{reply_note}.",
                    tcp_res.latency_ms.unwrap_or(0)
                ),
            });
        }

        // 2. Fallback UDP clásico (50200↔40200) para controladoras RDC6445G/S
        let (socket, local_port_40200_free) = bind_ruida_socket()?;
        let (udp_handshake_ok, controller_reply_hex, latency_ms, udp_error) = if tcp_res.tcp_connected {
            (false, None, tcp_res.latency_ms, tcp_res.os_error.clone())
        } else {
            probe_udp_handshake_internal(target_ip, port, &socket)
        };
        drop(socket);

        let ping_ok = Command::new("ping")
            .args(["-c", "1", "-W", "900", &ip_str])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);

        let reachable = udp_handshake_ok || tcp_res.tcp_connected || ping_ok;
        let transport_mode = if udp_handshake_ok {
            Some("UDP (50200↔40200)".into())
        } else if tcp_res.tcp_connected {
            Some("TCP (50200 abierto)".into())
        } else {
            None
        };

        let port_note = if local_port_40200_free {
            "Puerto UDP local 40200 libre."
        } else {
            "Puerto local 40200 ocupado por LightBurn (cerrá LightBurn para envío directo)."
        };

        let combined_err = tcp_res
            .os_error
            .as_deref()
            .or(udp_error.as_deref())
            .unwrap_or("");
        let macos_perm_hint = is_macos_permission_error(combined_err);

        let message = if udp_handshake_ok {
            format!(
                "✓ Vank 9060 online ({}:{} · UDP 50200↔40200) · Handshake Ruida OK en {} ms. {}",
                ip_str,
                port,
                latency_ms.unwrap_or(0),
                port_note
            )
        } else if macos_perm_hint {
            format!(
                "macOS bloqueó el socket de red local hacia {}:{} (Privacidad → Red local). Habilitá 'Astra Studio' en Ajustes del Sistema → Privacidad y seguridad → Red local.",
                ip_str, port
            )
        } else if tcp_res.tcp_connected {
            format!(
                "Puerto TCP {}:{} abierto (RDC8445S), pero la controladora no devolvió ACK a la consulta Ruida. Si LightBurn está conectado a la máquina, cerralo y volvé a probar.",
                ip_str, port
            )
        } else if ping_ok {
            format!(
                "Red IP alcanzable ({}:{}), pero no respondió por TCP ni UDP en {}. Verificá que 'Astra Studio' tenga permiso en Ajustes → Privacidad → Red local, que la Vank esté encendida y LightBurn cerrado. {}",
                ip_str, port, port, port_note
            )
        } else {
            format!(
                "Sin respuesta desde {}:{}. Verificá alimentación de la Vank 9060 y red Wi-Fi / cable LAN. {}",
                ip_str, port, port_note
            )
        };

        Ok(RuidaProbeResponse {
            reachable,
            ping_ok,
            udp_handshake_ok,
            transport_mode,
            controller_reply_hex,
            latency_ms,
            ip: ip_str,
            port,
            local_port_40200_free,
            message,
        })
    })
    .await
    .map_err(|e| format!("Error interno al probar conexión con Vank 9060: {e}"))?
}

/// Consulta de solo lectura del estado en vivo de la Vank 9060 (`GetStates_Fast` `DA 00 05 7E` / `DA 00 04 00`).
/// Permite detectar exactamente cuándo el operador presiona Start en la máquina y cuándo termina el grabado/corte.
#[tauri::command]
pub async fn query_ruida_machine_status(ip: String, port: u16) -> Result<RuidaMachineStatus, String> {
    let target_ip = parse_ipv4(&ip)?;
    if port == 0 {
        return Err("Puerto Ruida inválido (debe ser > 0).".into());
    }

    tauri::async_runtime::spawn_blocking(move || {
        let queries: [([u8; 4], u8); 3] = [
            ([0xDA, 0x00, 0x05, 0x7E], RUIDA_MAGIC),
            ([0xDA, 0x00, 0x04, 0x00], RUIDA_MAGIC),
            ([0xDA, 0x00, 0x04, 0x00], RUIDA_MAGIC_ALT),
        ];

        // 1. Vía TCP Packet (RDC8445S puerto 50200)
        if let Ok(mut stream) = try_connect_ruida_tcp(target_ip, port, 700) {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(550)));
            let _ = stream.set_write_timeout(Some(Duration::from_millis(550)));

            for (raw_query, magic) in queries {
                let payload = build_safe_tcp_probe_payload(&raw_query, magic);
                let started = Instant::now();
                if stream.write_all(&payload).and_then(|_| stream.flush()).is_err() {
                    continue;
                }

                let mut buf = [0u8; 64];
                let mut total_n = 0usize;
                for _ in 0..3 {
                    match stream.read(&mut buf[total_n..]) {
                        Ok(n) if n > 0 => {
                            total_n += n;
                            if decode_ruida_states_reply(&buf[..total_n], magic).is_some()
                                || total_n >= 12
                            {
                                break;
                            }
                            let _ = stream.set_read_timeout(Some(Duration::from_millis(80)));
                        }
                        _ => break,
                    }
                }

                if total_n > 0 {
                    if let Some(bits) = decode_ruida_states_reply(&buf[..total_n], magic) {
                        let _ = stream.shutdown(Shutdown::Both);
                        return Ok(RuidaMachineStatus {
                            reachable: true,
                            is_running: (bits & 0x01) != 0,
                            is_paused: (bits & 0x02) != 0,
                            is_framing: (bits & (1 << 17)) != 0,
                            state_bits: bits,
                            raw_reply_hex: Some(format_hex_preview(&buf[..total_n])),
                            transport_mode: Some("TCP_PK".into()),
                            latency_ms: Some(started.elapsed().as_millis() as u64),
                        });
                    }
                }
            }
            let _ = stream.shutdown(Shutdown::Both);
        }

        // 2. Fallback UDP clásico (50200↔40200)
        if let Ok((socket, _)) = bind_ruida_socket() {
            let remote_addr = SocketAddr::V4(SocketAddrV4::new(target_ip, port));
            let _ = socket.set_write_timeout(Some(Duration::from_millis(400)));
            let mut buf = [0u8; 64];
            for (raw_query, magic) in queries {
                let query = build_safe_ruida_probe_packet_with(&raw_query, magic);
                drain_stale_datagrams(&socket);
                let started = Instant::now();
                if socket.send_to(&query, remote_addr).is_err() {
                    continue;
                }
                if let Ok((n, _)) =
                    recv_from_expected_ip(&socket, target_ip, &mut buf, Duration::from_millis(550))
                {
                    if let Some(bits) = decode_ruida_states_reply(&buf[..n], magic) {
                        return Ok(RuidaMachineStatus {
                            reachable: true,
                            is_running: (bits & 0x01) != 0,
                            is_paused: (bits & 0x02) != 0,
                            is_framing: (bits & (1 << 17)) != 0,
                            state_bits: bits,
                            raw_reply_hex: Some(format_hex_preview(&buf[..n])),
                            transport_mode: Some("UDP".into()),
                            latency_ms: Some(started.elapsed().as_millis() as u64),
                        });
                    }
                }
            }
        }

        Ok(RuidaMachineStatus {
            reachable: false,
            is_running: false,
            is_paused: false,
            is_framing: false,
            state_bits: 0,
            raw_reply_hex: None,
            transport_mode: None,
            latency_ms: None,
        })
    })
    .await
    .map_err(|e| format!("Error interno al consultar estado Ruida: {e}"))?
}

fn query_tcp_da00_register(
    stream: &mut TcpStream,
    reg_hi: u8,
    reg_lo: u8,
    magic: u8,
) -> Option<u32> {
    let payload = build_safe_tcp_probe_payload(&[0xDA, 0x00, reg_hi, reg_lo], magic);
    stream.write_all(&payload).ok()?;
    stream.flush().ok()?;
    let mut buf = [0u8; 64];
    let mut total_n = 0usize;
    for _ in 0..3 {
        match stream.read(&mut buf[total_n..]) {
            Ok(n) if n > 0 => {
                total_n += n;
                if let Some(val) =
                    decode_ruida_da01_register_reply(&buf[..total_n], reg_hi, reg_lo, magic)
                {
                    return Some(val);
                }
                if total_n >= 12 {
                    break;
                }
            }
            _ => break,
        }
    }
    None
}

/// Consulta automáticamente en la Vank 9060 (`ReadSimulationValues` de LightBurn)
/// las aceleraciones y velocidades máximas reales de la controladora para calibrar tiempos 1:1.
#[tauri::command]
pub async fn query_ruida_motion_params(
    ip: String,
    port: u16,
) -> Result<RuidaMotionParamsResponse, String> {
    let target_ip = parse_ipv4(&ip)?;
    if port == 0 {
        return Err("Puerto Ruida inválido.".into());
    }

    tauri::async_runtime::spawn_blocking(move || {
        let mut resp = RuidaMotionParamsResponse {
            calibrated: false,
            idle_speed_mm_s: None,
            idle_accel_mm_s2: None,
            max_speed_x_mm_s: None,
            max_speed_y_mm_s: None,
            cut_accel_x_mm_s2: None,
            cut_accel_y_mm_s2: None,
            scan_accel_x_mm_s2: None,
            scan_accel_y_mm_s2: None,
            speed_factor: None,
        };

        if let Ok(mut stream) = try_connect_ruida_tcp(target_ip, port, 900) {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(450)));
            let _ = stream.set_write_timeout(Some(Duration::from_millis(450)));

            let read_scaled = |s: &mut TcpStream, hi: u8, lo: u8, div: f64| -> Option<f64> {
                query_tcp_da00_register(s, hi, lo, RUIDA_MAGIC).map(|v| (v as f64) / div)
            };

            resp.idle_speed_mm_s = read_scaled(&mut stream, 0x00, 0x05, 1000.0);
            resp.max_speed_x_mm_s = read_scaled(&mut stream, 0x00, 0x23, 1000.0);
            resp.max_speed_y_mm_s = read_scaled(&mut stream, 0x00, 0x33, 1000.0);
            resp.cut_accel_x_mm_s2 = read_scaled(&mut stream, 0x00, 0x25, 1000.0);
            resp.cut_accel_y_mm_s2 = read_scaled(&mut stream, 0x00, 0x35, 1000.0);
            resp.idle_accel_mm_s2 = read_scaled(&mut stream, 0x02, 0x02, 1000.0);
            resp.speed_factor = read_scaled(&mut stream, 0x02, 0x1A, 100.0);
            resp.scan_accel_x_mm_s2 = read_scaled(&mut stream, 0x02, 0x25, 1000.0);
            resp.scan_accel_y_mm_s2 = read_scaled(&mut stream, 0x02, 0x35, 1000.0);

            resp.calibrated = resp.idle_speed_mm_s.is_some()
                || resp.cut_accel_x_mm_s2.is_some()
                || resp.scan_accel_x_mm_s2.is_some();
            let _ = stream.shutdown(Shutdown::Both);
        }

        Ok(resp)
    })
    .await
    .map_err(|e| format!("Error interno al leer parámetros de movimiento Ruida: {e}"))?
}

fn query_ruida_rotary_telemetry_internal(
    target_ip: Ipv4Addr,
    port: u16,
) -> RuidaRotaryTelemetryResponse {
    let mut resp = RuidaRotaryTelemetryResponse {
        reachable: false,
        transport_mode: None,
        latency_ms: None,
        state_bits: 0,
        is_running: false,
        is_paused: false,
        is_framing: false,
        max_speed_x_mm_s: None,
        max_speed_y_mm_s: None,
        cut_accel_x_mm_s2: None,
        cut_accel_y_mm_s2: None,
        scan_accel_y_mm_s2: None,
        idle_speed_mm_s: None,
        speed_factor: None,
        y_step_register_raw: None,
        u_step_register_raw: None,
        axis_flags_raw: None,
        files_count: 0,
        rotary_file_names: Vec::new(),
    };

    // 1. Vía TCP Packet (RDC8445S): lectura segura DA 00 de estado + parámetros de ejes Y/U + archivos
    if let Ok(mut stream) = try_connect_ruida_tcp(target_ip, port, 900) {
        let _ = stream.set_read_timeout(Some(Duration::from_millis(450)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(450)));
        let started = Instant::now();

        if let Some(bits) = query_tcp_da00_register(&mut stream, 0x04, 0x00, RUIDA_MAGIC)
            .or_else(|| query_tcp_da00_register(&mut stream, 0x04, 0x00, RUIDA_MAGIC_ALT))
        {
            resp.state_bits = bits;
            resp.is_running = (bits & 0x01) != 0;
            resp.is_paused = (bits & 0x02) != 0;
            resp.is_framing = (bits & (1 << 17)) != 0;
            resp.reachable = true;
            resp.transport_mode = Some("TCP_PK".into());
            resp.latency_ms = Some(started.elapsed().as_millis().max(1) as u64);
        }

        let read_scaled = |s: &mut TcpStream, hi: u8, lo: u8, div: f64| -> Option<f64> {
            query_tcp_da00_register(s, hi, lo, RUIDA_MAGIC).map(|v| (v as f64) / div)
        };

        resp.idle_speed_mm_s = read_scaled(&mut stream, 0x00, 0x05, 1000.0);
        resp.max_speed_x_mm_s = read_scaled(&mut stream, 0x00, 0x23, 1000.0);
        resp.max_speed_y_mm_s = read_scaled(&mut stream, 0x00, 0x33, 1000.0);
        resp.cut_accel_x_mm_s2 = read_scaled(&mut stream, 0x00, 0x25, 1000.0);
        resp.cut_accel_y_mm_s2 = read_scaled(&mut stream, 0x00, 0x35, 1000.0);
        resp.scan_accel_y_mm_s2 = read_scaled(&mut stream, 0x02, 0x35, 1000.0);
        resp.speed_factor = read_scaled(&mut stream, 0x02, 0x1A, 100.0);
        resp.y_step_register_raw = query_tcp_da00_register(&mut stream, 0x00, 0x31, RUIDA_MAGIC);
        resp.u_step_register_raw = query_tcp_da00_register(&mut stream, 0x00, 0x41, RUIDA_MAGIC);
        resp.axis_flags_raw = query_tcp_da00_register(&mut stream, 0x02, 0x10, RUIDA_MAGIC);

        if resp.max_speed_y_mm_s.is_some() || resp.y_step_register_raw.is_some() {
            resp.reachable = true;
            if resp.transport_mode.is_none() {
                resp.transport_mode = Some("TCP_PK".into());
                resp.latency_ms = Some(started.elapsed().as_millis().max(1) as u64);
            }
        }

        if let Some(total_raw) = query_tcp_da00_register(&mut stream, 0x04, 0x05, RUIDA_MAGIC) {
            resp.files_count = total_raw;
            let count = total_raw.min(20);
            if count > 0 {
                let end = count.min(10);
                let cmd = [
                    0xE5,
                    0x0A,
                    0x00,
                    0x00,
                    ((end >> 7) & 0x7f) as u8,
                    (end & 0x7f) as u8,
                ];
                let payload = build_safe_tcp_probe_payload(&cmd, RUIDA_MAGIC);
                if stream.write_all(&payload).and_then(|_| stream.flush()).is_ok() {
                    let mut buf = [0u8; 512];
                    if let Ok(n) = stream.read(&mut buf) {
                        if n > 0 {
                            for f in parse_ruida_e50a_file_records(&buf[..n], 0, RUIDA_MAGIC) {
                                let upper = f.name.to_uppercase();
                                if upper.contains("ROT") || upper.contains("CAL") {
                                    resp.rotary_file_names.push(f.name);
                                }
                            }
                        }
                    }
                }
            }
        }

        let _ = stream.shutdown(Shutdown::Both);
        if resp.reachable {
            return resp;
        }
    }

    // 2. Fallback UDP clásico (50200↔40200) para detectar estado vivo
    if let Ok((socket, _)) = bind_ruida_socket() {
        let remote_addr = SocketAddr::V4(SocketAddrV4::new(target_ip, port));
        let _ = socket.set_write_timeout(Some(Duration::from_millis(400)));
        let mut buf = [0u8; 64];
        for (raw_query, magic) in [([0xDAu8, 0x00, 0x04, 0x00], RUIDA_MAGIC), ([0xDAu8, 0x00, 0x05, 0x7E], RUIDA_MAGIC)] {
            let query = build_safe_ruida_probe_packet_with(&raw_query, magic);
            drain_stale_datagrams(&socket);
            let started = Instant::now();
            if socket.send_to(&query, remote_addr).is_err() {
                continue;
            }
            if let Ok((n, _)) =
                recv_from_expected_ip(&socket, target_ip, &mut buf, Duration::from_millis(550))
            {
                if let Some(bits) = decode_ruida_states_reply(&buf[..n], magic) {
                    resp.reachable = true;
                    resp.state_bits = bits;
                    resp.is_running = (bits & 0x01) != 0;
                    resp.is_paused = (bits & 0x02) != 0;
                    resp.is_framing = (bits & (1 << 17)) != 0;
                    resp.transport_mode = Some("UDP".into());
                    resp.latency_ms = Some(started.elapsed().as_millis().max(1) as u64);
                    break;
                }
            }
        }
    }

    resp
}

/// Consulta segura de telemetría del controlador Ruida Vank 9060 para auto-detección y calibración rotativa.
#[tauri::command]
pub async fn query_ruida_rotary_telemetry(
    ip: String,
    port: u16,
) -> Result<RuidaRotaryTelemetryResponse, String> {
    let target_ip = parse_ipv4(&ip)?;
    if port == 0 {
        return Err("Puerto Ruida inválido.".into());
    }

    tauri::async_runtime::spawn_blocking(move || query_ruida_rotary_telemetry_internal(target_ip, port))
        .await
        .map_err(|e| format!("Error interno al consultar telemetría rotativa Ruida: {e}"))
}

/// Consulta los archivos almacenados en memoria de la controladora Ruida Vank 9060 (`DA 00 04 05` + `E5 0A`).
#[tauri::command]
pub async fn list_ruida_files(ip: String, port: u16) -> Result<RuidaFilesListResponse, String> {
    let target_ip = parse_ipv4(&ip)?;
    if port == 0 {
        return Err("Puerto Ruida inválido.".into());
    }

    tauri::async_runtime::spawn_blocking(move || {
        let mut files: Vec<RuidaControllerFile> = Vec::new();
        let Ok(mut stream) = try_connect_ruida_tcp(target_ip, port, 900) else {
            return Ok(RuidaFilesListResponse {
                reachable: false,
                files,
            });
        };
        let _ = stream.set_read_timeout(Some(Duration::from_millis(650)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(450)));

        let Some(total_count_raw) = query_tcp_da00_register(&mut stream, 0x04, 0x05, RUIDA_MAGIC) else {
            let _ = stream.shutdown(Shutdown::Both);
            return Ok(RuidaFilesListResponse {
                reachable: true,
                files,
            });
        };

        let count = total_count_raw.min(40);
        let mut start = 0u32;
        while start < count {
            let end = (start + 9).min(count);
            let cmd = [
                0xE5,
                0x0A,
                ((start >> 7) & 0x7f) as u8,
                (start & 0x7f) as u8,
                ((end >> 7) & 0x7f) as u8,
                (end & 0x7f) as u8,
            ];
            let payload = build_safe_tcp_probe_payload(&cmd, RUIDA_MAGIC);
            if stream.write_all(&payload).and_then(|_| stream.flush()).is_err() {
                break;
            }
            let mut buf = [0u8; 512];
            let mut total_n = 0usize;
            for _ in 0..3 {
                match stream.read(&mut buf[total_n..]) {
                    Ok(n) if n > 0 => {
                        total_n += n;
                        if total_n >= 34 {
                            let _ = stream.set_read_timeout(Some(Duration::from_millis(80)));
                        }
                    }
                    _ => break,
                }
            }
            let _ = stream.set_read_timeout(Some(Duration::from_millis(650)));
            if total_n > 0 {
                files.extend(parse_ruida_e50a_file_records(
                    &buf[..total_n],
                    start,
                    RUIDA_MAGIC,
                ));
            }
            start += 10;
        }

        let _ = stream.shutdown(Shutdown::Both);
        Ok(RuidaFilesListResponse {
            reachable: true,
            files,
        })
    })
    .await
    .map_err(|e| format!("Error interno al listar archivos de Vank 9060: {e}"))?
}

#[derive(Serialize)]
pub struct RuidaPanelActionResponse {
    pub ok: bool,
    pub reachable: bool,
    pub message: String,
}

#[derive(Serialize)]
pub struct SmartRelayHttpResponse {
    pub ok: bool,
    pub status_code: Option<u16>,
    pub body_preview: String,
    pub message: String,
}

fn send_ruida_panel_action_internal(
    target_ip: Ipv4Addr,
    panel_port: u16,
    cmd: &[u8],
    action_label: &str,
) -> RuidaPanelActionResponse {
    let remote = SocketAddr::from((target_ip, panel_port));
    let sock = UdpSocket::bind(("0.0.0.0", 40207))
        .or_else(|_| UdpSocket::bind(("0.0.0.0", 0)));
    let Ok(sock) = sock else {
        return RuidaPanelActionResponse {
            ok: false,
            reachable: false,
            message: "No se pudo abrir socket UDP local para enviar comando al panel Ruida."
                .to_string(),
        };
    };

    let _ = sock.set_read_timeout(Some(Duration::from_millis(450)));
    let _ = sock.set_write_timeout(Some(Duration::from_millis(450)));

    if sock.send_to(&[0xCC], remote).is_err() {
        return RuidaPanelActionResponse {
            ok: false,
            reachable: false,
            message: format!("Sin respuesta UDP en {target_ip}:{panel_port}."),
        };
    }

    let mut ack_buf = [0u8; 64];
    let handshake_ok = match sock.recv_from(&mut ack_buf) {
        Ok((n, _)) if n >= 1 => ack_buf[0] == 0xCC || ack_buf[0] == 0xC6,
        _ => false,
    };

    let sent_cmd = sock.send_to(cmd, remote).is_ok();
    let _ = sock.set_read_timeout(Some(Duration::from_millis(180)));
    let mut cmd_ack = [0u8; 32];
    let _ = sock.recv_from(&mut cmd_ack);
    let _ = sock.send_to(&[0xCD], remote);

    if sent_cmd && handshake_ok {
        RuidaPanelActionResponse {
            ok: true,
            reachable: true,
            message: format!("Comando \"{action_label}\" enviado a la controladora Ruida ({target_ip}:{panel_port})."),
        }
    } else if sent_cmd {
        RuidaPanelActionResponse {
            ok: false,
            reachable: false,
            message: format!(
                "Se intentó \"{action_label}\" hacia {target_ip}:{panel_port}, pero el puerto remoto 50207 no devolvió confirmación."
            ),
        }
    } else {
        RuidaPanelActionResponse {
            ok: false,
            reachable: false,
            message: format!("No se pudo enviar \"{action_label}\" a {target_ip}:{panel_port}."),
        }
    }
}

/// Envía comandos de panel remoto al puerto UDP 50207 de Ruida RDC8445S:
/// - `stop`: 0xA5 0x50 0x09 (Detener trabajo + apagar láser/aire)
/// - `pause`: 0xA5 0x50 0x06 (Pausar / Reanudar)
/// - `reset`: 0xA5 0x50 0x5A (Reiniciar controladora Ruida)
#[tauri::command]
pub async fn send_ruida_panel_action(
    ip: String,
    port: u16,
    action: String,
) -> Result<RuidaPanelActionResponse, String> {
    let target_ip = parse_ipv4(&ip)?;
    if port == 0 {
        return Err("Puerto Ruida inválido.".into());
    }
    let clean_action = action.trim().to_ascii_lowercase();
    let (cmd, label): (&[u8], &str) = match clean_action.as_str() {
        "stop" => (&[0xA5, 0x50, 0x09], "STOP / Detener trabajo"),
        "pause" => (&[0xA5, 0x50, 0x06], "Pausa / Reanudar"),
        "reset" => (&[0xA5, 0x50, 0x5A], "Reset de controladora"),
        _ => return Err("Acción Ruida no válida. Usar stop, pause o reset.".into()),
    };

    // Puerto de comandos remotos Ruida = 50207 cuando se configura el puerto estándar 50200
    let panel_port = if port == 50200 { 50207 } else { port };
    tauri::async_runtime::spawn_blocking(move || {
        send_ruida_panel_action_internal(target_ip, panel_port, cmd, label)
    })
    .await
    .map_err(|e| format!("Error interno al enviar comando remoto a Ruida: {e}"))
}

fn trigger_smart_relay_http_internal(
    url: &str,
    method: &str,
    body_json: Option<&str>,
    auth_header: Option<&str>,
) -> Result<SmartRelayHttpResponse, String> {
    if url.contains('\r') || url.contains('\n') {
        return Err("URL de relé inválida.".into());
    }
    let trimmed = url.trim();
    let without_scheme = trimmed
        .strip_prefix("http://")
        .ok_or_else(|| "La URL del relé local debe comenzar con http:// (ej. http://192.168.0.210/...).".to_string())?;

    let (authority, path_and_query) = match without_scheme.find('/') {
        Some(idx) => (&without_scheme[..idx], &without_scheme[idx..]),
        None => (without_scheme, "/"),
    };
    if authority.is_empty() {
        return Err("Falta la dirección IP o host del relé.".into());
    }

    let (host, port_num): (&str, u16) = match authority.rfind(':') {
        Some(colon) => {
            let p = authority[colon + 1..]
                .parse::<u16>()
                .map_err(|_| "Puerto inválido en URL de relé.".to_string())?;
            (&authority[..colon], p)
        }
        None => (authority, 80),
    };

    use std::net::ToSocketAddrs;
    let addrs: Vec<SocketAddr> = format!("{host}:{port_num}")
        .to_socket_addrs()
        .map_err(|e| format!("No se pudo resolver {host}:{port_num}: {e}"))?
        .collect();
    let Some(&addr) = addrs.first() else {
        return Err(format!("Sin dirección válida para {host}:{port_num}."));
    };

    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(2200))
        .map_err(|e| format!("Sin conexión con relé 220V en {host}:{port_num} ({e})."))?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(2200)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(2200)));

    let clean_method = if method.eq_ignore_ascii_case("POST") {
        "POST"
    } else {
        "GET"
    };
    let mut req = format!(
        "{clean_method} {path_and_query} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n"
    );
    if let Some(auth) = auth_header {
        let clean_auth = auth.trim();
        if !clean_auth.is_empty() && !clean_auth.contains('\r') && !clean_auth.contains('\n') {
            req.push_str(&format!("Authorization: {clean_auth}\r\n"));
        }
    }
    if let Some(body) = body_json {
        if clean_method == "POST" {
            req.push_str("Content-Type: application/json\r\n");
            req.push_str(&format!("Content-Length: {}\r\n\r\n{}", body.len(), body));
        } else {
            req.push_str("\r\n");
        }
    } else {
        req.push_str("\r\n");
    }

    stream
        .write_all(req.as_bytes())
        .and_then(|_| stream.flush())
        .map_err(|e| format!("Error enviando orden al relé 220V: {e}"))?;

    let mut resp_buf = [0u8; 1024];
    let n = stream.read(&mut resp_buf).unwrap_or(0);
    let text = String::from_utf8_lossy(&resp_buf[..n]).to_string();
    let status_code = text
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok());
    let body_preview = text
        .split("\r\n\r\n")
        .nth(1)
        .unwrap_or("")
        .trim()
        .chars()
        .take(180)
        .collect::<String>();

    let ok = status_code.map(|c| (200..300).contains(&c)).unwrap_or(false);
    Ok(SmartRelayHttpResponse {
        ok,
        status_code,
        body_preview,
        message: if ok {
            format!("Relé 220 V respondió OK (HTTP {}).", status_code.unwrap_or(200))
        } else {
            format!(
                "Relé en {host}:{port_num} devolvió HTTP {}.",
                status_code.map(|c| c.to_string()).unwrap_or_else(|| "sin respuesta".to_string())
            )
        },
    })
}

/// Dispara una orden HTTP local hacia un relé inteligente 220V / contactor (Shelly, Tasmota, Home Assistant)
/// sin restricciones de CORS del WebView.
#[tauri::command]
pub async fn trigger_smart_relay_http(
    url: String,
    method: Option<String>,
    body_json: Option<String>,
    auth_header: Option<String>,
) -> Result<SmartRelayHttpResponse, String> {
    let clean_method = method.unwrap_or_else(|| "GET".to_string());
    tauri::async_runtime::spawn_blocking(move || {
        trigger_smart_relay_http_internal(
            &url,
            &clean_method,
            body_json.as_deref(),
            auth_header.as_deref(),
        )
    })
    .await
    .map_err(|e| format!("Error interno al comunicarse con relé 220V: {e}"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[test]
    fn validates_ipv4_addresses() {
        assert!(parse_ipv4("192.168.0.195").is_ok());
        assert!(parse_ipv4(" 10.0.0.50 ").is_ok());
        assert!(parse_ipv4("999.999.1.1").is_err());
        assert!(parse_ipv4("no-es-ip").is_err());
    }

    #[test]
    fn probe_packet_has_valid_16bit_checksum_and_only_read_query() {
        let pkt = build_safe_ruida_probe_packet();
        assert_eq!(pkt.len(), 6);
        let expected_sum: u16 = pkt[2..].iter().fold(0u16, |a, &b| a.wrapping_add(b as u16));
        let header_sum = u16::from_be_bytes([pkt[0], pkt[1]]);
        assert_eq!(header_sum, expected_sum);
    }

    #[test]
    fn retries_on_cf_nak_and_succeeds_with_cc_ack_over_loopback() {
        let mock_ctrl = UdpSocket::bind("127.0.0.1:0").unwrap();
        let mock_port = mock_ctrl.local_addr().unwrap().port();
        mock_ctrl
            .set_read_timeout(Some(Duration::from_millis(2000)))
            .unwrap();

        let attempts_seen = Arc::new(AtomicUsize::new(0));
        let attempts_clone = Arc::clone(&attempts_seen);

        let handle = thread::spawn(move || {
            let mut buf = [0u8; 2048];
            // Paquete 1: primer intento -> 0xCF (checksum fail), segundo intento -> 0xCC (ACK OK)
            for req_idx in 0..3 {
                if let Ok((_n, src)) = mock_ctrl.recv_from(&mut buf) {
                    let count = attempts_clone.fetch_add(1, Ordering::SeqCst);
                    let reply = if req_idx == 0 && count == 0 {
                        RUIDA_NAK_CHECKSUM
                    } else {
                        RUIDA_ACK_OK
                    };
                    let _ = mock_ctrl.send_to(&[reply], src);
                }
            }
        });

        let host_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let packets = vec![
            build_checksum_udp_packet(&[0x11, 0x22, 0x33]),
            build_checksum_udp_packet(&[0x44, 0x55, 0x66]),
        ];

        let mut progress_steps = Vec::new();
        let res = upload_packets_internal(
            Ipv4Addr::LOCALHOST,
            mock_port,
            &packets,
            &host_sock,
            true,
            |p| progress_steps.push(p.percent),
        )
        .unwrap();

        handle.join().unwrap();
        assert!(res.success);
        assert_eq!(res.packets_sent, 2);
        assert_eq!(res.retries, 1);
        assert_eq!(attempts_seen.load(Ordering::SeqCst), 3);
        assert_eq!(progress_steps, vec![50, 100]);
    }

    #[test]
    fn aborts_when_controller_keeps_returning_cf_nak() {
        let mock_ctrl = UdpSocket::bind("127.0.0.1:0").unwrap();
        let mock_port = mock_ctrl.local_addr().unwrap().port();
        mock_ctrl
            .set_read_timeout(Some(Duration::from_millis(1500)))
            .unwrap();

        let handle = thread::spawn(move || {
            let mut buf = [0u8; 512];
            for _ in 0..MAX_RETRIES_PER_PACKET {
                if let Ok((_n, src)) = mock_ctrl.recv_from(&mut buf) {
                    let _ = mock_ctrl.send_to(&[RUIDA_NAK_CHECKSUM], src);
                }
            }
        });

        let host_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let packets = vec![build_checksum_udp_packet(&[0x11, 0x22, 0x33])];

        let err = upload_packets_internal(
            Ipv4Addr::LOCALHOST,
            mock_port,
            &packets,
            &host_sock,
            true,
            |_| {},
        )
        .err()
        .unwrap();

        handle.join().unwrap();
        assert!(err.contains("NAK 0xCF"));
    }

    #[test]
    fn probe_handshake_succeeds_against_local_mock_ruida_controller() {
        let mock_ctrl = UdpSocket::bind("127.0.0.1:0").unwrap();
        let mock_port = mock_ctrl.local_addr().unwrap().port();
        mock_ctrl
            .set_read_timeout(Some(Duration::from_millis(1000)))
            .unwrap();

        let handle = thread::spawn(move || {
            let mut buf = [0u8; 256];
            if let Ok((n, src)) = mock_ctrl.recv_from(&mut buf) {
                if n >= 6 {
                    let _ = mock_ctrl.send_to(&[RUIDA_ACK_OK, 0xDA, 0x01, 0x05], src);
                }
            }
        });

        let host_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let (ok, hex, latency, _err) =
            probe_udp_handshake_internal(Ipv4Addr::LOCALHOST, mock_port, &host_sock);
        handle.join().unwrap();
        assert!(ok);
        assert_eq!(hex.as_deref(), Some("CC DA 01 05"));
        assert!(latency.is_some());
    }

    #[test]
    fn tcp_packet_upload_strips_checksum_retries_on_nak_and_tracks_progress() {
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mock_port = listener.local_addr().unwrap().port();
        let received_payloads = Arc::new(std::sync::Mutex::new(Vec::<Vec<u8>>::new()));
        let payloads_clone = Arc::clone(&received_payloads);

        let handle = thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            conn.set_read_timeout(Some(Duration::from_millis(2000))).unwrap();
            let mut buf = [0u8; 256];
            for req_idx in 0..3 {
                if let Ok(n) = conn.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    payloads_clone.lock().unwrap().push(buf[..n].to_vec());
                    let reply = if req_idx == 0 {
                        RUIDA_NAK_ALT
                    } else {
                        RUIDA_ACK_ALT
                    };
                    let _ = conn.write_all(&[reply]);
                    let _ = conn.flush();
                }
            }
        });

        let mut stream = try_connect_ruida_tcp(Ipv4Addr::LOCALHOST, mock_port, 1500).unwrap();
        let packets = vec![
            build_checksum_udp_packet(&[0x11, 0x22, 0x33]),
            build_checksum_udp_packet(&[0x44, 0x55, 0x66]),
        ];
        let mut progress_steps = Vec::new();

        let res = upload_packets_tcp_internal(
            Ipv4Addr::LOCALHOST,
            mock_port,
            &packets,
            &mut stream,
            |p| progress_steps.push(p.percent),
        )
        .unwrap();

        handle.join().unwrap();
        assert!(res.success);
        assert_eq!(res.transport_mode, "TCP (RDC8445S)");
        assert_eq!(res.packets_sent, 2);
        assert_eq!(res.bytes_sent, 6);
        assert_eq!(res.retries, 1);
        assert_eq!(progress_steps, vec![50, 100]);

        let seen = received_payloads.lock().unwrap();
        assert_eq!(
            *seen,
            vec![
                vec![0x11, 0x22, 0x33],
                vec![0x11, 0x22, 0x33],
                vec![0x44, 0x55, 0x66],
            ]
        );
    }

    #[test]
    fn tcp_probe_handshake_succeeds_against_mock_rdc8445s_controller() {
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mock_port = listener.local_addr().unwrap().port();
        let observed_len = Arc::new(AtomicUsize::new(0));
        let len_clone = Arc::clone(&observed_len);

        let handle = thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            conn.set_read_timeout(Some(Duration::from_millis(1500))).unwrap();
            let mut buf = [0u8; 64];
            if let Ok(n) = conn.read(&mut buf) {
                len_clone.store(n, Ordering::SeqCst);
                let _ = conn.write_all(&[RUIDA_ACK_ALT, 0xDA, 0x01, 0x05]);
                let _ = conn.flush();
            }
        });

        let outcome = probe_tcp_handshake_internal(Ipv4Addr::LOCALHOST, mock_port);
        handle.join().unwrap();
        assert!(outcome.tcp_connected);
        assert!(outcome.handshake_ok);
        assert_eq!(observed_len.load(Ordering::SeqCst), 4);
        assert_eq!(outcome.reply_hex.as_deref(), Some("C6 DA 01 05"));
        assert!(outcome.latency_ms.is_some());
    }

    #[test]
    fn decodes_ruida_machine_state_bits_for_running_paused_and_idle() {
        let make_wire = |bits: u32, with_ack: bool| {
            let b4 = ((bits >> 28) & 0x7f) as u8;
            let b5 = ((bits >> 21) & 0x7f) as u8;
            let b6 = ((bits >> 14) & 0x7f) as u8;
            let b7 = ((bits >> 7) & 0x7f) as u8;
            let b8 = (bits & 0x7f) as u8;
            let raw = [0xDA, 0x01, 0x04, 0x00, b4, b5, b6, b7, b8];
            let mut out = Vec::new();
            if with_ack {
                out.push(RUIDA_ACK_ALT);
            }
            for &b in &raw {
                out.push(scramble_ruida_byte(b, RUIDA_MAGIC));
            }
            out
        };

        let running_wire = make_wire(0x01, true);
        let bits_run = decode_ruida_states_reply(&running_wire, RUIDA_MAGIC).unwrap();
        assert_ne!(bits_run & 0x01, 0);
        assert_eq!(bits_run & 0x02, 0);

        let paused_wire = make_wire(0x03, false);
        let bits_paused = decode_ruida_states_reply(&paused_wire, RUIDA_MAGIC).unwrap();
        assert_ne!(bits_paused & 0x01, 0);
        assert_ne!(bits_paused & 0x02, 0);

        let framing_wire = make_wire(1 << 17, false);
        let bits_framing = decode_ruida_states_reply(&framing_wire, RUIDA_MAGIC).unwrap();
        assert_ne!(bits_framing & (1 << 17), 0);

        let idle_wire = make_wire(0x00, true);
        let bits_idle = decode_ruida_states_reply(&idle_wire, RUIDA_MAGIC).unwrap();
        assert_eq!(bits_idle, 0);
    }

    #[test]
    fn decodes_ruida_vendor_registers_and_file_records() {
        // Simula registro 0x0225 = 3,000,000 (3000 mm/s^2)
        let val: u32 = 3_000_000;
        let raw = [
            0xDA,
            0x01,
            0x02,
            0x25,
            ((val >> 28) & 0x7f) as u8,
            ((val >> 21) & 0x7f) as u8,
            ((val >> 14) & 0x7f) as u8,
            ((val >> 7) & 0x7f) as u8,
            (val & 0x7f) as u8,
        ];
        let wire: Vec<u8> = raw
            .iter()
            .map(|&b| scramble_ruida_byte(b, RUIDA_MAGIC))
            .collect();
        let decoded = decode_ruida_da01_register_reply(&wire, 0x02, 0x25, RUIDA_MAGIC).unwrap();
        assert_eq!(decoded, 3_000_000);

        // Simula cabecera E5 0A + 1 registro de 32 bytes con nombre "ASTRA01"
        let mut rec_raw = vec![0xE5, 0x0A];
        let mut rec1 = vec![0u8; 32];
        rec1[0] = 0x01;
        rec1[8..15].copy_from_slice(b"ASTRA01");
        rec_raw.extend_from_slice(&rec1);
        let rec_wire: Vec<u8> = rec_raw
            .iter()
            .map(|&b| scramble_ruida_byte(b, RUIDA_MAGIC))
            .collect();
        let files = parse_ruida_e50a_file_records(&rec_wire, 0, RUIDA_MAGIC);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].name, "ASTRA01");
    }

    #[test]
    fn sends_ruida_panel_stop_and_triggers_mock_smart_relay_http() {
        use std::net::TcpListener;

        // 1. Mock UDP 50207 Ruida panel endpoint
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let mock_udp_port = sock.local_addr().unwrap().port();
        let observed = Arc::new(AtomicUsize::new(0));
        let obs_clone = Arc::clone(&observed);

        let udp_handle = thread::spawn(move || {
            sock.set_read_timeout(Some(Duration::from_millis(1200))).unwrap();
            let mut buf = [0u8; 32];
            for _ in 0..3 {
                if let Ok((n, src)) = sock.recv_from(&mut buf) {
                    if n == 1 && buf[0] == 0xCC {
                        let _ = sock.send_to(&[0xCC], src);
                    } else if n == 3 && buf[..3] == [0xA5, 0x50, 0x09] {
                        obs_clone.store(1, Ordering::SeqCst);
                        let _ = sock.send_to(&[0xCC], src);
                    }
                }
            }
        });

        let panel_res = send_ruida_panel_action_internal(
            Ipv4Addr::LOCALHOST,
            mock_udp_port,
            &[0xA5, 0x50, 0x09],
            "STOP",
        );
        udp_handle.join().unwrap();
        assert!(panel_res.ok);
        assert!(panel_res.reachable);
        assert_eq!(observed.load(Ordering::SeqCst), 1);

        // 2. Mock local Shelly/Tasmota HTTP server
        let http_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mock_http_port = http_listener.local_addr().unwrap().port();
        let http_handle = thread::spawn(move || {
            let (mut conn, _) = http_listener.accept().unwrap();
            let mut buf = [0u8; 512];
            let _ = conn.read(&mut buf);
            let _ = conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 13\r\n\r\n{\"was_on\":true}");
        });

        let relay_res = trigger_smart_relay_http_internal(
            &format!("http://127.0.0.1:{mock_http_port}/rpc/Switch.Set?id=0&on=false"),
            "GET",
            None,
            None,
        )
        .unwrap();
        http_handle.join().unwrap();
        assert!(relay_res.ok);
        assert_eq!(relay_res.status_code, Some(200));
        assert!(relay_res.body_preview.contains("was_on"));
    }

    #[test]
    fn queries_ruida_rotary_telemetry_from_mock_controller() {
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mock_port = listener.local_addr().unwrap().port();

        let encode_da01 = |hi: u8, lo: u8, val: u32| -> Vec<u8> {
            let raw = [
                0xDA,
                0x01,
                hi,
                lo,
                ((val >> 28) & 0x7f) as u8,
                ((val >> 21) & 0x7f) as u8,
                ((val >> 14) & 0x7f) as u8,
                ((val >> 7) & 0x7f) as u8,
                (val & 0x7f) as u8,
            ];
            let mut out = vec![RUIDA_ACK_ALT];
            for &b in &raw {
                out.push(scramble_ruida_byte(b, RUIDA_MAGIC));
            }
            out
        };

        let handle = thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            conn.set_read_timeout(Some(Duration::from_millis(1200))).unwrap();
            let mut buf = [0u8; 64];
            while let Ok(n) = conn.read(&mut buf) {
                if n == 0 {
                    break;
                }
                if n == 4 {
                    let dec: Vec<u8> = buf[..4]
                        .iter()
                        .map(|&b| unscramble_ruida_byte(b, RUIDA_MAGIC))
                        .collect();
                    if dec[0] == 0xDA && dec[1] == 0x00 {
                        let reply = match (dec[2], dec[3]) {
                            (0x04, 0x00) => encode_da01(0x04, 0x00, 0x00),
                            (0x00, 0x33) => encode_da01(0x00, 0x33, 180_000), // 180 mm/s en Y
                            (0x00, 0x35) => encode_da01(0x00, 0x35, 900_000), // 900 mm/s^2 accel Y
                            (0x00, 0x31) => encode_da01(0x00, 0x31, 6400),
                            (0x04, 0x05) => encode_da01(0x04, 0x05, 0),
                            (hi, lo) => encode_da01(hi, lo, 0),
                        };
                        let _ = conn.write_all(&reply);
                        let _ = conn.flush();
                    }
                }
            }
        });

        let telemetry = query_ruida_rotary_telemetry_internal(Ipv4Addr::LOCALHOST, mock_port);
        handle.join().unwrap();
        assert!(telemetry.reachable);
        assert_eq!(telemetry.max_speed_y_mm_s, Some(180.0));
        assert_eq!(telemetry.cut_accel_y_mm_s2, Some(900.0));
        assert_eq!(telemetry.y_step_register_raw, Some(6400));
    }
}
