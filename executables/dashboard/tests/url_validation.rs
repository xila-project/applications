use dashboard::configuration::{Invalid, validate_url};

#[test]
fn url_refuses_userinfo_query_and_fragment() {
    for bad in [
        "https://name:password@grafana.example.com",
        "https://user@grafana.example.com",
        "https://grafana.example.com?a=b",
        "https://grafana.example.com#frag",
    ] {
        assert_eq!(validate_url(bad), Err(Invalid::Url), "{bad}");
    }
}
