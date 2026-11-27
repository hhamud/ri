//! Small, platform-independent decisions shared by the address bar and native host.

pub fn valid_address(address: &str) -> bool {
    if address == "about:blank" {
        return true;
    }
    let Some((scheme, rest)) = address.split_once("://") else {
        return false;
    };
    matches!(scheme, "http" | "https")
        && !rest.is_empty()
        && !rest.starts_with(['/', '?', '#'])
        && !address.chars().any(char::is_whitespace)
        && !address.chars().any(char::is_control)
}

pub fn needs_navigation(loaded: Option<&str>, requested: &str) -> bool {
    loaded != Some(requested)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_bar_only_accepts_web_pages_or_blank() {
        for address in [
            "about:blank",
            "https://example.com",
            "http://localhost:3000/a?b=c#d",
        ] {
            assert!(valid_address(address), "{address}");
        }
        for address in [
            "",
            "https://",
            "https:///a",
            "https://?q=a",
            "https://#a",
            "https://a b",
            "https://a\n",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,x",
            "example.com",
        ] {
            assert!(!valid_address(address), "{address}");
        }
    }

    #[test]
    fn repeated_frames_do_not_reload_but_new_addresses_do() {
        let addresses = ["about:blank", "https://a.test", "http://localhost:3000"];
        for requested in addresses {
            assert!(needs_navigation(None, requested));
            for loaded in addresses {
                assert_eq!(
                    needs_navigation(Some(loaded), requested),
                    loaded != requested
                );
            }
        }
    }
}
