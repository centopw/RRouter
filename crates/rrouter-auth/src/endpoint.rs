use crate::query::with_query;
use crate::registry::ProviderSpec;

pub fn capability_endpoint(
    native: &str,
    override_url: Option<&str>,
    spec: &ProviderSpec,
) -> String {
    let base = match override_url {
        None => native.to_string(),
        Some(base) => match (reqwest::Url::parse(native), reqwest::Url::parse(base)) {
            (Ok(native), Ok(mut out)) => {
                out.set_path(native.path());
                out.to_string()
            }
            _ => base.to_string(),
        },
    };
    with_query(&base, spec)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry;

    fn openai() -> &'static ProviderSpec {
        registry::get("openai").expect("openai")
    }

    #[test]
    fn without_an_override_the_reviewed_endpoint_stands() {
        let spec = openai();
        assert_eq!(
            capability_endpoint("https://api.openai.com/v1/files", None, spec),
            "https://api.openai.com/v1/files"
        );
    }

    #[test]
    fn an_override_moves_the_origin_and_keeps_the_reviewed_path() {
        let spec = openai();
        assert_eq!(
            capability_endpoint(
                "https://api.openai.com/v1/files",
                Some("http://127.0.0.1:8080"),
                spec
            ),
            "http://127.0.0.1:8080/v1/files"
        );
    }

    #[test]
    fn the_overrides_own_query_survives_and_a_manifest_parameter_fills_gaps() {
        let spec = ProviderSpec {
            query: &[("api-version", "2024-10-21")],
            ..*openai()
        };
        let url = capability_endpoint(
            "https://api.openai.com/v1/files",
            Some("https://tenant.example/v1/files?trace=1"),
            &spec,
        );
        assert_eq!(
            url,
            "https://tenant.example/v1/files?trace=1&api-version=2024-10-21"
        );

        let url = capability_endpoint(
            "https://api.openai.com/v1/files",
            Some("https://tenant.example?api-version=preview"),
            &spec,
        );
        assert_eq!(url, "https://tenant.example/v1/files?api-version=preview");
    }
}
