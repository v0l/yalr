use std::net::SocketAddr;

use axum::http::HeaderMap;

pub fn client_ip(headers: &HeaderMap, peer: Option<SocketAddr>) -> Option<String> {
    headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .next_back()
        .map(str::to_string)
        .or_else(|| peer.map(|p| p.ip().to_string()))
}

pub fn client_key(headers: &HeaderMap, peer: Option<SocketAddr>) -> String {
    client_ip(headers, peer).unwrap_or_else(|| "unknown".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(values: &[&str]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for v in values {
            map.append("x-forwarded-for", v.parse().unwrap());
        }
        map
    }

    #[test]
    fn a_forged_leading_value_is_ignored_for_the_address_our_proxy_appended() {
        let peer: Option<SocketAddr> = Some("10.0.0.1:1".parse().unwrap());
        assert_eq!(client_ip(&headers(&["6.6.6.6, 194.110.115.13"]), peer).as_deref(), Some("194.110.115.13"));
        assert_eq!(client_ip(&headers(&["6.6.6.6", "194.110.115.13"]), peer).as_deref(), Some("194.110.115.13"));
    }

    #[test]
    fn without_the_header_the_peer_is_used() {
        let peer: Option<SocketAddr> = Some("10.0.0.1:1".parse().unwrap());
        assert_eq!(client_ip(&HeaderMap::new(), peer).as_deref(), Some("10.0.0.1"));
        assert_eq!(client_ip(&HeaderMap::new(), None), None);
        assert_eq!(client_key(&HeaderMap::new(), None), "unknown");
    }
}
