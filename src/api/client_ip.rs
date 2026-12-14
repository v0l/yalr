use std::net::{IpAddr, SocketAddr};

use axum::http::HeaderMap;

fn header_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(name)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .next_back()
        .map(str::to_string)
}

pub fn client_ip(headers: &HeaderMap, peer: Option<SocketAddr>) -> Option<String> {
    header_value(headers, "x-real-ip")
        .or_else(|| header_value(headers, "x-forwarded-for"))
        .or_else(|| peer.map(|p| p.ip().to_string()))
}

pub fn client_key(headers: &HeaderMap, peer: Option<SocketAddr>) -> String {
    match client_ip(headers, peer) {
        Some(ip) => match ip.parse::<IpAddr>() {
            Ok(IpAddr::V6(v6)) if v6.to_ipv4_mapped().is_none() => {
                let s = v6.segments();
                format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
            }
            Ok(IpAddr::V6(v6)) => v6.to_ipv4_mapped().map(|v4| v4.to_string()).unwrap_or(ip),
            _ => ip,
        },
        None => "unknown".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (k, v) in pairs {
            map.append(*k, v.parse().unwrap());
        }
        map
    }

    fn peer() -> Option<SocketAddr> {
        Some("10.244.13.106:40000".parse().unwrap())
    }

    #[test]
    fn the_production_ingress_shape_gives_the_address_it_set() {
        let h = headers(&[("x-real-ip", "83.71.105.199"), ("x-forwarded-for", "83.71.105.199")]);
        assert_eq!(client_ip(&h, peer()).as_deref(), Some("83.71.105.199"));
    }

    #[test]
    fn x_real_ip_wins_over_a_forwarded_for_chain() {
        let h = headers(&[("x-forwarded-for", "6.6.6.6, 194.110.115.13"), ("x-real-ip", "194.110.115.13")]);
        assert_eq!(client_ip(&h, peer()).as_deref(), Some("194.110.115.13"));
    }

    #[test]
    fn a_forged_leading_value_is_ignored_for_the_address_our_proxy_appended() {
        assert_eq!(client_ip(&headers(&[("x-forwarded-for", "6.6.6.6, 194.110.115.13")]), peer()).as_deref(), Some("194.110.115.13"));
        assert_eq!(
            client_ip(&headers(&[("x-forwarded-for", "6.6.6.6"), ("x-forwarded-for", "194.110.115.13")]), peer()).as_deref(),
            Some("194.110.115.13")
        );
    }

    #[test]
    fn without_headers_the_peer_is_used() {
        assert_eq!(client_ip(&HeaderMap::new(), peer()).as_deref(), Some("10.244.13.106"));
        assert_eq!(client_ip(&HeaderMap::new(), None), None);
        assert_eq!(client_key(&HeaderMap::new(), None), "unknown");
    }

    #[test]
    fn ipv6_addresses_in_one_slash_64_share_a_key() {
        let a = client_key(&headers(&[("x-real-ip", "2001:bb6:ce3e:7a00::1")]), None);
        let b = client_key(&headers(&[("x-real-ip", "2001:bb6:ce3e:7a00:dead:beef:1:2")]), None);
        let other = client_key(&headers(&[("x-real-ip", "2001:bb6:ce3e:7a01::1")]), None);
        assert_eq!(a, b);
        assert_ne!(a, other);
        assert_eq!(client_key(&headers(&[("x-real-ip", "::ffff:194.110.115.13")]), None), "194.110.115.13");
        assert_eq!(client_key(&headers(&[("x-real-ip", "194.110.115.13")]), None), "194.110.115.13");
    }
}
