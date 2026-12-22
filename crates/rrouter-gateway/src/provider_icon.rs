use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::RwLock;
use std::time::{Duration, Instant};

use bytes::Bytes;
use reqwest::header::ACCEPT;
use reqwest::redirect::Policy;
use reqwest::Url;

use crate::proxy::{read_capped, read_truncated};

const MAX_ICON_BYTES: usize = 256 * 1024;
const MAX_PAGE_BYTES: usize = 256 * 1024;
const MAX_REDIRECTS: usize = 4;
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(8);
const FOUND_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const MISSING_TTL: Duration = Duration::from_secs(60 * 60);
const PRIVATE_SUFFIXES: [&str; 7] = [
    ".localhost",
    ".local",
    ".localdomain",
    ".internal",
    ".home.arpa",
    ".lan",
    ".intranet",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Icon {
    pub media_type: &'static str,
    pub body: Bytes,
}

#[derive(Default)]
pub struct ProviderIcons {
    found: RwLock<HashMap<String, (Instant, Option<Icon>)>>,
}

impl ProviderIcons {
    pub async fn get(&self, base_url: &str) -> Option<Icon> {
        if let Some(cached) = self.cached(base_url) {
            return cached;
        }
        let icon = tokio::time::timeout(LOOKUP_TIMEOUT, find(base_url))
            .await
            .ok()
            .flatten();
        self.found
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(base_url.to_string(), (Instant::now(), icon.clone()));
        icon
    }

    fn cached(&self, base_url: &str) -> Option<Option<Icon>> {
        let found = self.found.read().unwrap_or_else(|e| e.into_inner());
        let (at, icon) = found.get(base_url)?;
        let ttl = if icon.is_some() {
            FOUND_TTL
        } else {
            MISSING_TTL
        };
        (at.elapsed() < ttl).then(|| icon.clone())
    }
}

async fn find(base_url: &str) -> Option<Icon> {
    let base = Url::parse(base_url).ok()?;
    let own_host = base.host_str()?.to_string();
    let client = client(own_host.clone())?;
    for site in sites(&base) {
        let mut links = page_icons(&client, &site).await;
        links.extend(site.join("/favicon.ico"));
        for link in links {
            if !may_fetch(&link, &own_host) {
                continue;
            }
            if let Some(icon) = fetch_icon(&client, link).await {
                return Some(icon);
            }
        }
    }
    None
}

fn client(own_host: String) -> Option<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(LOOKUP_TIMEOUT)
        .redirect(Policy::custom(move |attempt| {
            if attempt.previous().len() > MAX_REDIRECTS || !may_fetch(attempt.url(), &own_host) {
                attempt.stop()
            } else {
                attempt.follow()
            }
        }))
        .build()
        .ok()
}

fn sites(base: &Url) -> Vec<Url> {
    let Ok(own) = base.join("/") else {
        return Vec::new();
    };
    let mut sites = vec![own];
    let parent = base
        .domain()
        .filter(|_| is_public(base))
        .and_then(|host| host.split_once('.'))
        .map(|(_, parent)| parent)
        .filter(|parent| parent.contains('.'))
        .and_then(|parent| Url::parse(&format!("https://{parent}/")).ok());
    sites.extend(parent);
    sites
}

fn may_fetch(url: &Url, own_host: &str) -> bool {
    matches!(url.scheme(), "http" | "https") && (url.host_str() == Some(own_host) || is_public(url))
}

fn is_public(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        let [a, b, ..] = ip.octets();
        return !(a == 0
            || a >= 224
            || (a == 100 && (64..128).contains(&b))
            || ip.is_loopback()
            || ip.is_private()
            || ip.is_link_local()
            || ip.is_documentation());
    }
    let host = host.trim_end_matches('.');
    host.contains('.')
        && !host.contains(':')
        && !PRIVATE_SUFFIXES.iter().any(|suffix| host.ends_with(suffix))
}

async fn page_icons(client: &reqwest::Client, site: &Url) -> Vec<Url> {
    let Ok(resp) = client
        .get(site.clone())
        .header(ACCEPT, "text/html")
        .send()
        .await
    else {
        return Vec::new();
    };
    if !resp.status().is_success() {
        return Vec::new();
    }
    let landed = resp.url().clone();
    let Ok(page) = read_truncated(resp, MAX_PAGE_BYTES).await else {
        return Vec::new();
    };
    declared_icons(&String::from_utf8_lossy(&page))
        .into_iter()
        .filter_map(|href| landed.join(&href).ok())
        .collect()
}

fn declared_icons(page: &str) -> Vec<String> {
    let lower = page.to_ascii_lowercase();
    let mut icons: Vec<(u32, String)> = lower
        .match_indices("<link")
        .filter_map(|(start, _)| {
            let end = start + lower[start..].find('>')?;
            let tag = &page[start + "<link".len()..end];
            let rel = attribute(tag, "rel")?.to_ascii_lowercase();
            let is_icon = rel
                .split_ascii_whitespace()
                .any(|word| word == "icon" || word == "apple-touch-icon");
            let href = attribute(tag, "href").filter(|href| !href.is_empty())?;
            is_icon.then(|| (sharpness(tag, &href), href.replace("&amp;", "&")))
        })
        .collect();
    icons.sort_by_key(|(sharpness, _)| std::cmp::Reverse(*sharpness));
    icons.into_iter().map(|(_, href)| href).collect()
}

fn sharpness(tag: &str, href: &str) -> u32 {
    let path = href.split(['?', '#']).next().unwrap_or(href);
    if path.to_ascii_lowercase().ends_with(".svg") {
        return u32::MAX;
    }
    attribute(tag, "sizes")
        .and_then(|sizes| {
            sizes
                .split_ascii_whitespace()
                .filter_map(|size| size.split(['x', 'X']).next()?.parse().ok())
                .max()
        })
        .unwrap_or(0)
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let mut rest = tag;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '/');
        if rest.is_empty() {
            return None;
        }
        let end = rest
            .find(|c: char| c.is_ascii_whitespace() || c == '=')
            .unwrap_or(rest.len());
        let key = &rest[..end];
        rest = rest[end..].trim_start();
        let mut value = "";
        if let Some(after) = rest.strip_prefix('=') {
            let after = after.trim_start();
            let quote = after.chars().next().filter(|c| matches!(c, '"' | '\''));
            let (body, close) = match quote {
                Some(quote) => (&after[1..], after[1..].find(quote)),
                None => (after, after.find(|c: char| c.is_ascii_whitespace())),
            };
            let close = close.unwrap_or(body.len());
            value = &body[..close];
            rest = body[close..].trim_start_matches(['"', '\'']);
        }
        if key.eq_ignore_ascii_case(name) {
            return Some(value.trim().to_string());
        }
    }
}

async fn fetch_icon(client: &reqwest::Client, url: Url) -> Option<Icon> {
    let resp = client
        .get(url)
        .header(ACCEPT, "image/*")
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body = read_capped(resp, MAX_ICON_BYTES).await.ok()?;
    let media_type = image_type(&body)?;
    Some(Icon { media_type, body })
}

fn image_type(body: &[u8]) -> Option<&'static str> {
    if body.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if body.starts_with(&[0, 0, 1, 0]) {
        return Some("image/x-icon");
    }
    if body.starts_with(&[0xff, 0xd8, 0xff]) {
        return Some("image/jpeg");
    }
    if body.starts_with(b"GIF8") {
        return Some("image/gif");
    }
    if body.starts_with(b"RIFF") && body.get(8..12) == Some(b"WEBP") {
        return Some("image/webp");
    }
    let head = String::from_utf8_lossy(&body[..body.len().min(1024)]).to_ascii_lowercase();
    let head = head.trim_start_matches('\u{feff}').trim_start();
    let is_svg = head.starts_with("<svg")
        || ((head.starts_with("<?xml")
            || head.starts_with("<!--")
            || head.starts_with("<!doctype svg"))
            && head.contains("<svg"));
    is_svg.then_some("image/svg+xml")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(raw: &str) -> Url {
        Url::parse(raw).expect("url")
    }

    #[test]
    fn an_api_host_is_followed_by_its_parent_site() {
        let hosts = |raw: &str| -> Vec<String> {
            sites(&url(raw)).iter().map(ToString::to_string).collect()
        };
        assert_eq!(
            hosts("https://api.acme.ai/v1"),
            ["https://api.acme.ai/", "https://acme.ai/"]
        );
        assert_eq!(hosts("https://acme.ai/v1"), ["https://acme.ai/"]);
        assert_eq!(hosts("http://10.0.0.5:8000/v1"), ["http://10.0.0.5:8000/"]);
        assert_eq!(hosts("http://llm.box.local/v1"), ["http://llm.box.local/"]);
    }

    #[test]
    fn a_page_may_only_point_at_its_own_host_or_a_public_one() {
        for allowed in ["https://cdn.acme.ai/i.png", "http://10.0.0.5/i.png"] {
            assert!(may_fetch(&url(allowed), "10.0.0.5"), "{allowed}");
        }
        for refused in [
            "http://127.0.0.1/i.png",
            "http://169.254.169.254/latest",
            "http://192.168.1.4/i.png",
            "http://100.64.0.1/i.png",
            "http://[::1]/i.png",
            "http://localhost/i.png",
            "http://redis/i.png",
            "http://vault.internal/i.png",
            "file:///etc/passwd",
        ] {
            assert!(!may_fetch(&url(refused), "acme.ai"), "{refused}");
        }
    }

    #[test]
    fn declared_icons_come_sharpest_first() {
        let page = r#"<head><LINK rel="stylesheet" href="/a.css">
            <link rel="shortcut icon" href=/small.ico>
            <link sizes="32x32" href='/mid.png?a=1&amp;b=2' rel='icon'/>
            <link rel="apple-touch-icon" sizes="180x180" href="/big.png">
            <link rel="icon" type="image/svg+xml" href="/mark.svg">
            <link rel="mask-icon" href="/mask.svg"><link rel="icon"></head>"#;
        assert_eq!(
            declared_icons(page),
            ["/mark.svg", "/big.png", "/mid.png?a=1&b=2", "/small.ico"]
        );
    }

    #[test]
    fn only_image_bytes_count_as_an_icon() {
        assert_eq!(image_type(b"\x89PNG\r\n\x1a\n...."), Some("image/png"));
        assert_eq!(image_type(&[0, 0, 1, 0, 3, 0]), Some("image/x-icon"));
        assert_eq!(
            image_type(b"<?xml version=\"1.0\"?><svg/>"),
            Some("image/svg+xml")
        );
        assert_eq!(image_type(b"<!doctype html><svg></svg>"), None);
        assert_eq!(image_type(b"{\"error\":\"not found\"}"), None);
        assert_eq!(image_type(b""), None);
    }
}
