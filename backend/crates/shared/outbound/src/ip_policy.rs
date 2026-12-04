use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

const fn v4(bytes: [u8; 4]) -> IpAddr {
    IpAddr::V4(Ipv4Addr::from_octets(bytes))
}

const fn v6(bits: u128) -> IpAddr {
    IpAddr::V6(Ipv6Addr::from_bits(bits))
}

// Entire special-use blocks are excluded, including any individual anycast exceptions within
// 192.0.0.0/24 and 2001::/23. Guarded requests have no reason to reach protocol infrastructure.
const BLOCKED: &[(IpAddr, u8)] = &[
    (v4([0, 0, 0, 0]), 8),
    (v4([10, 0, 0, 0]), 8),
    (v4([100, 64, 0, 0]), 10),
    (v4([127, 0, 0, 0]), 8),
    (v4([169, 254, 0, 0]), 16),
    (v4([172, 16, 0, 0]), 12),
    (v4([192, 0, 0, 0]), 24),
    (v4([192, 0, 2, 0]), 24),
    (v4([192, 88, 99, 0]), 24),
    (v4([192, 168, 0, 0]), 16),
    (v4([198, 18, 0, 0]), 15),
    (v4([198, 51, 100, 0]), 24),
    (v4([203, 0, 113, 0]), 24),
    (v4([224, 0, 0, 0]), 4),
    (v4([240, 0, 0, 0]), 4), // Includes the limited broadcast address.
    // Native IPv6 is limited to 2000::/3 (global unicast). These ranges within it
    // are reserved for protocol assignments (including Teredo) and documentation.
    (v6(0x2001_0000_0000_0000_0000_0000_0000_0000), 23),
    (v6(0x2001_0db8_0000_0000_0000_0000_0000_0000), 32),
    (v6(0x3fff_0000_0000_0000_0000_0000_0000_0000), 20),
];

pub(super) fn is_restricted(ip: IpAddr) -> bool {
    let ip = match ip {
        IpAddr::V6(ip) => {
            if let Some(mapped) = ip.to_ipv4_mapped() {
                return is_restricted(IpAddr::V4(mapped));
            }

            let segments = ip.segments();
            let bits = ip.to_bits();
            if bits >> 32 == 0x0064_ff9b_0000_0000_0000_0000 {
                return is_restricted(IpAddr::V4(Ipv4Addr::from_bits(bits as u32)));
            }
            if segments[0] == 0x2002 {
                let embedded = (u32::from(segments[1]) << 16) | u32::from(segments[2]);
                return is_restricted(IpAddr::V4(Ipv4Addr::from_bits(embedded)));
            }
            if segments[0] & 0xe000 != 0x2000 {
                // Includes loopback, unspecified, unassigned space, local translation prefixes,
                // ULA (including AWS metadata), link/site-local and multicast.
                return true;
            }
            IpAddr::V6(ip)
        }
        IpAddr::V4(_) => ip,
    };

    BLOCKED
        .iter()
        .any(|&(network, prefix)| match (ip, network) {
            (IpAddr::V4(ip), IpAddr::V4(network)) => {
                ip.to_bits() >> (32 - prefix) == network.to_bits() >> (32 - prefix)
            }
            (IpAddr::V6(ip), IpAddr::V6(network)) => {
                ip.to_bits() >> (128 - prefix) == network.to_bits() >> (128 - prefix)
            }
            _ => false,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipv4_boundaries_and_embedded_ipv4_obey_the_same_policy() {
        let ranges = [
            ("0.0.0.0", "0.255.255.255"),
            ("10.0.0.0", "10.255.255.255"),
            ("100.64.0.0", "100.127.255.255"),
            ("127.0.0.0", "127.255.255.255"),
            ("169.254.0.0", "169.254.255.255"),
            ("172.16.0.0", "172.31.255.255"),
            ("192.0.0.0", "192.0.0.255"),
            ("192.0.2.0", "192.0.2.255"),
            ("192.88.99.0", "192.88.99.255"),
            ("192.168.0.0", "192.168.255.255"),
            ("198.18.0.0", "198.19.255.255"),
            ("198.51.100.0", "198.51.100.255"),
            ("203.0.113.0", "203.0.113.255"),
            ("224.0.0.0", "239.255.255.255"),
            ("240.0.0.0", "255.255.255.255"),
            ("169.254.169.254", "169.254.169.254"),
            ("10.0.0.1", "127.0.0.1"),
        ];
        for (start, end) in ranges {
            for ip in [start, end] {
                assert_ipv4_and_encodings(ip.parse().unwrap(), true);
            }
        }

        for ip in [
            "1.1.1.1",
            "8.8.8.8",
            "9.255.255.255",
            "11.0.0.0",
            "100.63.255.255",
            "100.128.0.0",
            "126.255.255.255",
            "128.0.0.0",
            "169.253.255.255",
            "169.255.0.0",
            "172.15.255.255",
            "172.32.0.0",
            "192.0.1.0",
            "192.0.1.255",
            "192.0.3.0",
            "192.88.98.255",
            "192.88.100.0",
            "192.167.255.255",
            "192.169.0.0",
            "198.17.255.255",
            "198.20.0.0",
            "198.51.99.255",
            "198.51.101.0",
            "203.0.112.255",
            "203.0.114.0",
            "223.255.255.255",
        ] {
            assert_ipv4_and_encodings(ip.parse().unwrap(), false);
        }
    }

    fn assert_ipv4_and_encodings(ip: Ipv4Addr, restricted: bool) {
        let [a, b, c, d] = ip.octets();
        let high = u16::from_be_bytes([a, b]);
        let low = u16::from_be_bytes([c, d]);
        let nat64 = Ipv6Addr::new(0x64, 0xff9b, 0, 0, 0, 0, high, low);
        let six_to_four = Ipv6Addr::new(0x2002, high, low, 0, 0, 0, 0, 0);
        for encoded in [
            ip.into(),
            ip.to_ipv6_mapped().into(),
            nat64.into(),
            six_to_four.into(),
        ] {
            assert_eq!(is_restricted(encoded), restricted, "{encoded}");
        }
    }

    #[test]
    fn ipv6_boundaries_and_metadata_are_restricted() {
        for ip in [
            "::",
            "::1",
            "::127.0.0.1",
            "64:ff9b:1::",
            "64:ff9b:1:ffff:ffff:ffff:ffff:ffff",
            "100::",
            "1fff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
            "2001::",
            "2001:0:ffff:ffff:ffff:ffff:ffff:ffff",
            "2001:1ff:ffff:ffff:ffff:ffff:ffff:ffff",
            "2001:db8::",
            "2001:db8:ffff:ffff:ffff:ffff:ffff:ffff",
            "3fff::",
            "3fff:fff:ffff:ffff:ffff:ffff:ffff:ffff",
            "4000::",
            "fc00::",
            "fdff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
            "fd00:ec2::254",
            "fe80::",
            "febf:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
            "fec0::",
            "feff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
            "ff00::",
            "ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
        ] {
            assert!(is_restricted(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "2001:200::",
            "2001:db7:ffff:ffff:ffff:ffff:ffff:ffff",
            "2001:db9::",
            "2606:4700::1111",
            "3ffe:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
            "3fff:1000::",
        ] {
            assert!(!is_restricted(ip.parse().unwrap()), "{ip}");
        }
    }
}
