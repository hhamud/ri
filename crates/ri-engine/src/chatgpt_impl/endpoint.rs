//! Provider endpoint classification and error messages.

use ri_sdk::api::provider_error_detail;

pub fn provider_endpoint_requires_key(api_base: &str) -> bool {
    use url::Host;

    let Ok(url) = url::Url::parse(api_base) else {
        return true;
    };
    match url.host() {
        Some(Host::Domain(host)) => {
            !(host.eq_ignore_ascii_case("localhost") || host.ends_with(".local"))
        }
        Some(Host::Ipv4(ip)) => !(ip.is_loopback() || ip.is_private() || ip.is_link_local()),
        Some(Host::Ipv6(ip)) => {
            let first = ip.segments()[0];
            let unique_local = first & 0xfe00 == 0xfc00;
            let link_local = first & 0xffc0 == 0xfe80;
            !(ip.is_loopback() || unique_local || link_local)
        }
        None => true,
    }
}

pub fn provider_error_message(status: reqwest::StatusCode, body: &str) -> String {
    match provider_error_detail(body) {
        Some(detail) => format!("Provider request failed ({status}): {detail}"),
        None => format!("Provider request failed ({status})"),
    }
}
