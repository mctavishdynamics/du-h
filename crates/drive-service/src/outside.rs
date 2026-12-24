//! Connections to an address that a customer named. The service connects only
//! to public addresses, so that nobody reaches through it what only it can
//! reach. Each name is looked up at each connection and every address that it
//! gives is judged then: a name that changes later does not lead inside. No
//! redirect is followed and no proxy is used.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use object_store::client::{HttpClient, HttpConnector};
use object_store::ClientOptions;
use reqwest_s3::dns::{Addrs, Name, Resolve, Resolving};

/// Whether an address is one of the public internet.
pub fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => public_v4(v4),
        IpAddr::V6(v6) => public_v6(v6),
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !matches!(
        (a, b, c),
        (0 | 10 | 127, _, _)
            | (100, 64..=127, _)
            | (169, 254, _)
            | (172, 16..=31, _)
            | (192, 0, 0 | 2)
            | (192, 88, 99)
            | (192, 168, _)
            | (198, 18 | 19, _)
            | (198, 51, 100)
            | (203, 0, 113)
            | (224..=255, _, _)
    )
}

fn public_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    let last = || {
        let [.., a, b, c, d] = ip.octets();
        Ipv4Addr::new(a, b, c, d)
    };
    match s {
        // An IPv4 address in the form of an IPv6 one, and through NAT64.
        [0, 0, 0, 0, 0, 0xffff, _, _] | [0x64, 0xff9b, 0, 0, 0, 0, _, _] => public_v4(last()),
        // Protocol assignments with Teredo, documentation, and 6to4.
        [0x2001, 0..=0x1ff | 0xdb8, ..] | [0x2002, ..] | [0x3fff, 0..=0xfff, ..] => false,
        // Only this part is given out for the internet.
        [first, ..] => first & 0xe000 == 0x2000,
    }
}

/// Reads the address of a storage: a scheme and a host, with a port at most.
pub fn endpoint(text: &str, private: bool) -> Result<String, &'static str> {
    let url = reqwest::Url::parse(text.trim()).map_err(|_| "the endpoint is not an address")?;
    match url.scheme() {
        "https" => {}
        "http" if private => {}
        _ => return Err("the endpoint must begin with https://"),
    }
    let plain = url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && matches!(url.path(), "" | "/");
    if !plain || text.len() > 256 {
        return Err("the endpoint is only https:// and the name of a host");
    }
    // Every spelling of a number is the same address after the parse. A name
    // is looked up when the service connects.
    let host = url.host_str().ok_or("the endpoint names no host")?;
    let number = host.trim_matches(['[', ']']).parse::<IpAddr>();
    if !private && number.is_ok_and(|ip| !public(ip)) {
        return Err(NOT_PUBLIC);
    }
    Ok(url.as_str().trim_end_matches('/').to_string())
}

pub const NOT_PUBLIC: &str = "the endpoint is not at a public address";

/// Looks a name up and gives only public addresses. One that is not refuses
/// the name as a whole.
struct Lookup {
    private: bool,
}

impl Resolve for Lookup {
    fn resolve(&self, name: Name) -> Resolving {
        let private = self.private;
        Box::pin(async move {
            let found: Vec<SocketAddr> =
                tokio::net::lookup_host((name.as_str(), 0)).await?.collect();
            if !private && found.iter().any(|a| !public(a.ip())) {
                return Err(NOT_PUBLIC.into());
            }
            Ok(Box::new(found.into_iter()) as Addrs)
        })
    }
}

/// Makes the HTTP client for the storage of a customer.
#[derive(Debug)]
pub struct Outside {
    pub private: bool,
}

impl HttpConnector for Outside {
    fn connect(&self, _: &ClientOptions) -> object_store::Result<HttpClient> {
        let client = reqwest_s3::Client::builder()
            .redirect(reqwest_s3::redirect::Policy::none())
            .no_proxy()
            .https_only(!self.private)
            .dns_resolver(Arc::new(Lookup {
                private: self.private,
            }))
            .connect_timeout(Duration::from_secs(5))
            .read_timeout(Duration::from_secs(30))
            .timeout(Duration::from_secs(300))
            .build()
            .map_err(|e| object_store::Error::Generic {
                store: "S3",
                source: Box::new(e),
            })?;
        Ok(HttpClient::new(client))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_addresses_of_the_internet_are_public() {
        for inside in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "192.0.0.1",
            "198.18.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "::127.0.0.1",
            "64:ff9b::a00:1",
            "64:ff9b:1::a00:1",
            "fc00::1",
            "fd12::1",
            "fe80::1",
            "ff02::1",
            "2001:db8::1",
            "2001::1",
            "2002:7f00:1::",
        ] {
            assert!(!public(inside.parse().unwrap()), "{inside}");
        }
        for outside in [
            "1.1.1.1",
            "172.32.0.1",
            "100.128.0.1",
            "2a01:4f8::1",
            "::ffff:1.1.1.1",
        ] {
            assert!(public(outside.parse().unwrap()), "{outside}");
        }
    }

    #[test]
    fn an_endpoint_is_a_host_and_nothing_else() {
        let good = endpoint("https://fsn1.example.com/", false).unwrap();
        assert_eq!(good, "https://fsn1.example.com");
        assert!(endpoint("https://s3.example.com:8443", false).is_ok());
        for bad in [
            "http://s3.example.com",
            "file:///etc/passwd",
            "https://user:word@s3.example.com",
            "https://s3.example.com/path",
            "https://s3.example.com/?x=1",
            "https://s3.example.com/#x",
            "https://127.0.0.1",
            "https://[::1]:9000",
            "https://2130706433",
            "https://0x7f.1",
            "https://169.254.169.254",
            "s3.example.com",
        ] {
            assert!(endpoint(bad, false).is_err(), "{bad}");
        }
        assert!(endpoint("http://127.0.0.1:9000", true).is_ok());
    }

    /// A name that leads inside is refused at the connection, and a redirect
    /// to an inner address is not followed.
    #[tokio::test]
    async fn a_name_or_a_redirect_never_leads_inside() {
        let lookup = Lookup { private: false };
        let refused = lookup.resolve("localhost".parse().unwrap()).await;
        assert!(refused.err().unwrap().to_string().contains("public"));

        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = asked.clone();
        let app = axum::Router::new()
            .route(
                "/go",
                axum::routing::get(|| async { axum::response::Redirect::temporary("/secret") }),
            )
            .route(
                "/secret",
                axum::routing::get(move || {
                    count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    async { "secret" }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = Outside { private: true }
            .connect(&ClientOptions::default())
            .unwrap();
        let request = axum::http::Request::get(format!("http://{at}/go"))
            .body(object_store::client::HttpRequestBody::empty())
            .unwrap();
        let answer = client.execute(request).await.unwrap();
        assert_eq!(answer.status().as_u16(), 307);
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 0);
    }
}
