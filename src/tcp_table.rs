use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::domain::AddressFamily;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TcpSocketEntry {
    pub address_family: AddressFamily,
    pub address: IpAddr,
    pub port: u16,
    pub uid: u32,
    pub inode: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TcpTableReport {
    pub entries: Vec<TcpSocketEntry>,
    pub errors: Vec<String>,
}

pub fn parse_proc_net_tcp(input: &str, address_family: AddressFamily) -> TcpTableReport {
    let mut entries = Vec::new();
    let mut errors = Vec::new();

    for (index, line) in input.lines().enumerate() {
        let line_number = index + 1;
        let line = line.trim();
        if line.is_empty() || line.starts_with("sl") {
            continue;
        }
        match parse_line(line, address_family) {
            Ok(Some(entry)) => entries.push(entry),
            Ok(None) => {}
            Err(error) => errors.push(format!("tcp table line {line_number}: {error}")),
        }
    }

    TcpTableReport { entries, errors }
}

fn parse_line(line: &str, address_family: AddressFamily) -> Result<Option<TcpSocketEntry>, String> {
    let fields: Vec<&str> = line.split_whitespace().collect();
    if fields.len() < 10 {
        return Err("too few fields".to_string());
    }
    if fields[3] != "0A" {
        return Ok(None);
    }

    let (address_hex, port_hex) = fields[1]
        .split_once(':')
        .ok_or_else(|| "local address is missing ':'".to_string())?;
    let address = parse_address(address_hex, address_family)?;
    let port = u16::from_str_radix(port_hex, 16)
        .map_err(|_| format!("invalid local port '{port_hex}'"))?;
    let uid = fields[7]
        .parse()
        .map_err(|_| format!("invalid uid '{}'", fields[7]))?;
    let inode = fields[9]
        .parse()
        .map_err(|_| format!("invalid socket inode '{}'", fields[9]))?;

    Ok(Some(TcpSocketEntry {
        address_family,
        address,
        port,
        uid,
        inode,
    }))
}

fn parse_address(hex: &str, address_family: AddressFamily) -> Result<IpAddr, String> {
    match address_family {
        AddressFamily::Ipv4 => {
            if hex.len() != 8 {
                return Err(format!("invalid IPv4 hex length {}", hex.len()));
            }
            let bytes = parse_hex_bytes(hex)?;
            let bytes = ordered_ipv4_bytes(&bytes, cfg!(target_endian = "little"));
            Ok(IpAddr::V4(Ipv4Addr::from(bytes)))
        }
        AddressFamily::Ipv6 => {
            if hex.len() != 32 {
                return Err(format!("invalid IPv6 hex length {}", hex.len()));
            }
            let raw = parse_hex_bytes(hex)?;
            let bytes = ordered_ipv6_bytes(&raw, cfg!(target_endian = "little"));
            Ok(IpAddr::V6(Ipv6Addr::from(bytes)))
        }
    }
}

fn ordered_ipv4_bytes(raw: &[u8], reverse_words: bool) -> [u8; 4] {
    if reverse_words {
        [raw[3], raw[2], raw[1], raw[0]]
    } else {
        [raw[0], raw[1], raw[2], raw[3]]
    }
}

fn ordered_ipv6_bytes(raw: &[u8], reverse_words: bool) -> [u8; 16] {
    let mut bytes = [0u8; 16];
    for word in 0..4 {
        for byte in 0..4 {
            let source = if reverse_words { 3 - byte } else { byte };
            bytes[word * 4 + byte] = raw[word * 4 + source];
        }
    }
    bytes
}

fn parse_hex_bytes(hex: &str) -> Result<Vec<u8>, String> {
    if hex.len() % 2 != 0 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(format!("invalid hex address '{hex}'"));
    }
    (0..hex.len())
        .step_by(2)
        .map(|index| {
            u8::from_str_radix(&hex[index..index + 2], 16)
                .map_err(|_| format!("invalid hex address '{hex}'"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(local: &str, state: &str, inode: u64) -> String {
        format!("   0: {local} 00000000:0000 {state} 00000000:00000000 00:00000000 00000000 1000 0 {inode} 1 0000000000000000 100 0 0 10 0")
    }

    #[test]
    fn ipv4_loopback_wildcard_and_byte_order_are_normalized() {
        let input = [
            "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode",
            &line("0100007F:1F90", "0A", 100),
            &line("00000000:0050", "0A", 101),
            &line("0201A8C0:3039", "0A", 102),
        ]
        .join("\n");

        let report = parse_proc_net_tcp(&input, AddressFamily::Ipv4);

        assert!(report.errors.is_empty());
        assert_eq!(report.entries.len(), 3);
        assert_eq!(report.entries[0].address, IpAddr::from([127, 0, 0, 1]));
        assert_eq!(report.entries[0].port, 8080);
        assert_eq!(report.entries[0].uid, 1000);
        assert_eq!(report.entries[0].inode, 100);
        assert_eq!(report.entries[1].address, IpAddr::from([0, 0, 0, 0]));
        assert_eq!(report.entries[1].port, 80);
        assert_eq!(report.entries[2].address, IpAddr::from([192, 168, 1, 2]));
        assert_eq!(report.entries[2].port, 12345);
    }

    #[test]
    fn ipv6_loopback_wildcard_and_word_byte_order_are_normalized() {
        let input = [
            line("00000000000000000000000001000000:1F90", "0A", 200),
            line("00000000000000000000000000000000:0050", "0A", 201),
            line("B80D0120000000000000000001000000:1F90", "0A", 202),
        ]
        .join("\n");

        let report = parse_proc_net_tcp(&input, AddressFamily::Ipv6);

        assert!(report.errors.is_empty());
        assert_eq!(report.entries[0].address, "::1".parse::<IpAddr>().unwrap());
        assert_eq!(report.entries[1].address, "::".parse::<IpAddr>().unwrap());
        assert_eq!(
            report.entries[2].address,
            "2001:db8::1".parse::<IpAddr>().unwrap()
        );
        assert_eq!(report.entries[0].port, 8080);
        assert_eq!(report.entries[2].port, 8080);
    }

    #[test]
    fn host_endian_words_are_normalized() {
        assert_eq!(
            ordered_ipv4_bytes(&[0x7f, 0x00, 0x00, 0x01], true),
            [1, 0, 0, 127]
        );
        assert_eq!(
            ordered_ipv4_bytes(&[0x7f, 0x00, 0x00, 0x01], false),
            [127, 0, 0, 1]
        );
    }

    #[test]
    fn connected_rows_are_excluded() {
        let input = [
            line("0100007F:1F90", "01", 100),
            line("0100007F:1F91", "0A", 101),
        ]
        .join("\n");

        let report = parse_proc_net_tcp(&input, AddressFamily::Ipv4);

        assert_eq!(report.entries.len(), 1);
        assert_eq!(report.entries[0].port, 8081);
    }

    #[test]
    fn broken_rows_do_not_drop_valid_rows() {
        let input = [
            "broken",
            &line("0100007F:1F90", "0A", 100),
            &line("0100007F:not-a-port", "0A", 101),
        ]
        .join("\n");

        let report = parse_proc_net_tcp(&input, AddressFamily::Ipv4);

        assert_eq!(report.entries.len(), 1);
        assert_eq!(report.errors.len(), 2);
    }
}
