//! A read-only S3 source. The reader signs its own requests (AWS signature
//! version 4) so that it makes no network request other than the reads that
//! it names here: ListObjectsV2 and GetObject. It never asks an instance
//! metadata endpoint or any other service for credentials; they come only
//! from a local AWS-compatible credential profile.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use drive_archive::error::{ArchiveError, Result};
use drive_archive::source::{check_key, Source};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

/// How the bucket appears in request URLs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Addressing {
    /// `https://endpoint/bucket/key`
    Path,
    /// `https://bucket.endpoint/key`
    Virtual,
}

/// Credentials given directly, as a client's keystore holds them. The
/// reader itself takes credentials only from a profile file.
#[derive(Clone)]
pub struct StaticKeys {
    pub access_key: String,
    pub secret_key: String,
}

impl std::fmt::Debug for StaticKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "StaticKeys({}, <secret>)", self.access_key)
    }
}

/// Options shared by every S3 source of one run.
#[derive(Clone, Debug)]
pub struct S3Options {
    /// The endpoint, such as `https://fsn1.your-objectstorage.com`. Without it,
    /// the profile's `endpoint_url`, else AWS for the region.
    pub endpoint: Option<String>,
    /// The region; without it, the profile's region, else `us-east-1`.
    pub region: Option<String>,
    /// The profile in the shared credentials file.
    pub profile: String,
    pub addressing: Addressing,
    /// When set, these credentials instead of the profile.
    pub keys: Option<StaticKeys>,
    /// How long one read is tried again while the storage does not answer.
    pub patience: Duration,
}

/// Ten minutes: a restore over a home connection meets short outages.
pub const PATIENCE: Duration = Duration::from_secs(600);

impl Default for S3Options {
    fn default() -> Self {
        Self {
            endpoint: None,
            region: None,
            profile: "default".into(),
            addressing: Addressing::Path,
            keys: None,
            patience: PATIENCE,
        }
    }
}

#[derive(Clone)]
struct Credentials {
    access_key: String,
    secret_key: String,
    session_token: Option<String>,
}

/// A storage root at `s3://bucket/prefix`. The prefix is the remapped
/// locator prefix of a root that was copied to another bucket: every key of
/// the format is read below it.
pub struct S3Source {
    name: String,
    bucket: String,
    prefix: String,
    endpoint: String,
    host: String,
    base_path: String,
    region: String,
    creds: Credentials,
    agent: ureq::Agent,
    patience: Duration,
}

fn access(msg: impl Into<String>) -> ArchiveError {
    ArchiveError::access(msg.into())
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

fn credentials_file() -> Option<PathBuf> {
    std::env::var_os("AWS_SHARED_CREDENTIALS_FILE")
        .map(PathBuf::from)
        .or_else(|| home().map(|h| h.join(".aws/credentials")))
}

fn config_file() -> Option<PathBuf> {
    std::env::var_os("AWS_CONFIG_FILE")
        .map(PathBuf::from)
        .or_else(|| home().map(|h| h.join(".aws/config")))
}

/// The sections of an INI file, each a map of keys to values.
fn read_ini(path: &Path) -> Option<BTreeMap<String, BTreeMap<String, String>>> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut out: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut section = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name.trim().to_string();
            out.entry(section.clone()).or_default();
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            out.entry(section.clone())
                .or_default()
                .insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    Some(out)
}

/// The credentials of a profile in the local credential file, for a client
/// that stores them in its keystore.
pub fn profile_keys(profile: &str) -> Result<StaticKeys> {
    let (c, _) = profile_settings(profile)?;
    Ok(StaticKeys {
        access_key: c.access_key,
        secret_key: c.secret_key,
    })
}

/// Why a profile cannot be used. A person who never saw such a file gets an
/// example of it.
fn no_profile(why: String, profile: &str) -> ArchiveError {
    eprintln!("The credential file looks like this, with your own read-only keys:\n");
    eprintln!("[{profile}]");
    eprintln!("aws_access_key_id = YOUR-ACCESS-KEY");
    eprintln!("aws_secret_access_key = YOUR-SECRET-KEY");
    eprintln!("region = YOUR-REGION\n");
    access(why)
}

fn profile_settings(profile: &str) -> Result<(Credentials, BTreeMap<String, String>)> {
    let path = credentials_file().ok_or_else(|| {
        access("no credential profile file: set HOME or AWS_SHARED_CREDENTIALS_FILE")
    })?;
    let ini = read_ini(&path).ok_or_else(|| {
        no_profile(
            format!("cannot read the credential file {}; create it with aws_access_key_id and aws_secret_access_key", path.display()),
            profile,
        )
    })?;
    let section = ini.get(profile).ok_or_else(|| {
        no_profile(
            format!(
                "the profile {profile:?} is not in {}; add it, or name another with --profile",
                path.display()
            ),
            profile,
        )
    })?;
    let get = |k: &str| section.get(k).filter(|v| !v.is_empty()).cloned();
    let need = |k: &str| {
        get(k).ok_or_else(|| {
            no_profile(
                format!("the profile {profile:?} in {} has no {k}", path.display()),
                profile,
            )
        })
    };
    let creds = Credentials {
        access_key: need("aws_access_key_id")?,
        secret_key: need("aws_secret_access_key")?,
        session_token: get("aws_session_token"),
    };
    // Region and endpoint may also be in the config file, under
    // `[profile name]`, or `[default]`.
    let mut settings = section.clone();
    if let Some(cfg) = config_file().and_then(|p| read_ini(&p)) {
        let key = if profile == "default" {
            "default".to_string()
        } else {
            format!("profile {profile}")
        };
        if let Some(s) = cfg.get(&key) {
            for (k, v) in s {
                settings.entry(k.clone()).or_insert_with(|| v.clone());
            }
        }
    }
    Ok((creds, settings))
}

impl S3Source {
    /// Opens `s3://bucket/prefix` and checks that it can be listed.
    pub fn open(spec: &str, opts: &S3Options) -> Result<Self> {
        let rest = spec
            .strip_prefix("s3://")
            .ok_or_else(|| ArchiveError::malformed(format!("{spec} is not an s3:// source")))?;
        let (bucket, prefix) = match rest.split_once('/') {
            Some((b, p)) => (b.to_string(), p.trim_matches('/').to_string()),
            None => (rest.to_string(), String::new()),
        };
        if bucket.is_empty()
            || !bucket
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.' || b == b'_')
        {
            return Err(ArchiveError::malformed(format!(
                "{spec}: {bucket:?} is not a bucket name"
            )));
        }
        if !prefix.is_empty() {
            check_key(&prefix)?;
        }
        let (creds, settings) = match &opts.keys {
            Some(k) => (
                Credentials {
                    access_key: k.access_key.clone(),
                    secret_key: k.secret_key.clone(),
                    session_token: None,
                },
                BTreeMap::new(),
            ),
            None => profile_settings(&opts.profile)?,
        };
        let region = opts
            .region
            .clone()
            .or_else(|| settings.get("region").cloned())
            .unwrap_or_else(|| "us-east-1".into());
        let endpoint = opts
            .endpoint
            .clone()
            .or_else(|| settings.get("endpoint_url").cloned())
            .unwrap_or_else(|| format!("https://s3.{region}.amazonaws.com"));
        let endpoint = endpoint.trim_end_matches('/').to_string();
        let (scheme, authority) = endpoint.split_once("://").ok_or_else(|| {
            ArchiveError::malformed(format!("the endpoint {endpoint} has no scheme"))
        })?;
        if scheme != "https" && scheme != "http" {
            return Err(ArchiveError::malformed(format!(
                "the endpoint {endpoint} is neither http nor https"
            )));
        }
        if authority.contains('/') {
            return Err(ArchiveError::malformed(format!(
                "the endpoint {endpoint} must not have a path"
            )));
        }
        let (endpoint, host, base_path) = match opts.addressing {
            Addressing::Path => (
                endpoint.clone(),
                authority.to_string(),
                format!("/{bucket}"),
            ),
            Addressing::Virtual => {
                let host = format!("{bucket}.{authority}");
                (format!("{scheme}://{host}"), host, String::new())
            }
        };
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(20))
            .timeout_read(Duration::from_secs(120))
            .redirects(0)
            .max_idle_connections_per_host(PARALLEL)
            .build();
        let source = Self {
            name: spec.to_string(),
            bucket,
            prefix,
            endpoint,
            host,
            base_path,
            region,
            creds,
            agent,
            patience: opts.patience,
        };
        // One small listing proves the address and the credentials before
        // any work. A wrong address is named soon.
        let soon = opts.patience.min(Duration::from_secs(20));
        source.list_page("archive/", None, 1, soon)?;
        Ok(source)
    }

    fn full_key(&self, key: &str) -> String {
        if self.prefix.is_empty() {
            key.to_string()
        } else {
            format!("{}/{key}", self.prefix)
        }
    }

    /// One signed request. The signature carries the time, so each try signs
    /// again.
    fn signed(&self, path: &str, query: &[(String, String)]) -> ureq::Request {
        let mut query: Vec<(String, String)> = query
            .iter()
            .map(|(k, v)| (uri_encode(k, true), uri_encode(v, true)))
            .collect();
        query.sort();
        let canonical_query = query
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("&");
        let canonical_path = format!("{}{}", self.base_path, uri_encode(path, false));
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let (date, stamp) = amz_dates(now);
        let payload_hash = hex::encode(Sha256::digest(b""));
        let mut headers: Vec<(String, String)> = vec![
            ("host".into(), self.host.clone()),
            ("x-amz-content-sha256".into(), payload_hash.clone()),
            ("x-amz-date".into(), stamp.clone()),
        ];
        if let Some(token) = &self.creds.session_token {
            headers.push(("x-amz-security-token".into(), token.clone()));
        }
        headers.sort();
        let canonical_headers: String = headers
            .iter()
            .map(|(k, v)| format!("{k}:{}\n", v.trim()))
            .collect();
        let signed_headers = headers
            .iter()
            .map(|(k, _)| k.as_str())
            .collect::<Vec<_>>()
            .join(";");
        let canonical = format!(
            "GET\n{canonical_path}\n{canonical_query}\n{canonical_headers}\n{signed_headers}\n{payload_hash}"
        );
        let scope = format!("{date}/{}/s3/aws4_request", self.region);
        let to_sign = format!(
            "AWS4-HMAC-SHA256\n{stamp}\n{scope}\n{}",
            hex::encode(Sha256::digest(canonical.as_bytes()))
        );
        let k_date = hmac(
            format!("AWS4{}", self.creds.secret_key).as_bytes(),
            date.as_bytes(),
        );
        let k_region = hmac(&k_date, self.region.as_bytes());
        let k_service = hmac(&k_region, b"s3");
        let k_signing = hmac(&k_service, b"aws4_request");
        let signature = hex::encode(hmac(&k_signing, to_sign.as_bytes()));
        let auth = format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
            self.creds.access_key
        );
        let url = if canonical_query.is_empty() {
            format!("{}{canonical_path}", self.endpoint)
        } else {
            format!("{}{canonical_path}?{canonical_query}", self.endpoint)
        };
        let mut req = self.agent.get(&url).set("authorization", &auth);
        for (k, v) in &headers {
            if k != "host" {
                req = req.set(k, v);
            }
        }
        req
    }

    /// Reads one response to its end. `Ok(None)` when the key does not
    /// exist. An outage, a cut body, 429 and 5xx are tried again for
    /// `patience`; a refusal is not.
    fn fetch(
        &self,
        path: &str,
        query: &[(String, String)],
        limit: usize,
        patience: Duration,
        what: &str,
    ) -> Result<Option<Vec<u8>>> {
        let started = Instant::now();
        let mut pause = Duration::from_millis(500);
        loop {
            let (why, asked) = match self.once(path, query, limit, what) {
                Ok(done) => return done,
                Err(again) => again,
            };
            let wait = match asked {
                Some(asked) => asked,
                None => jitter(pause),
            };
            pause = (pause * 2).min(MAX_PAUSE);
            if started.elapsed() + wait > patience {
                return Err(access(format!(
                    "{}: cannot read {what}, tried for {} seconds: {why}",
                    self.name,
                    started.elapsed().as_secs()
                )));
            }
            eprintln!(
                "{}: {what}: {why}; trying again in {:.1} seconds",
                self.name,
                wait.as_secs_f32()
            );
            std::thread::sleep(wait);
        }
    }

    /// One try: a final result, or why to try again and the wait that the
    /// server asked for.
    #[allow(clippy::type_complexity)]
    fn once(
        &self,
        path: &str,
        query: &[(String, String)],
        limit: usize,
        what: &str,
    ) -> std::result::Result<Result<Option<Vec<u8>>>, (String, Option<Duration>)> {
        let resp = match self.signed(path, query).call() {
            Ok(resp) if resp.status() == 200 => resp,
            Ok(resp) | Err(ureq::Error::Status(_, resp)) => {
                let code = resp.status();
                let asked = resp
                    .header("retry-after")
                    .and_then(|v| v.trim().parse().ok())
                    .map(Duration::from_secs);
                let body = resp.into_string().unwrap_or_default();
                let reason = xml_text(&body, "Code").unwrap_or_default();
                return match code {
                    404 => Ok(Ok(None)),
                    401 | 403 => Ok(Err(access(format!(
                        "{}: access refused ({code}): {reason}",
                        self.name
                    )))),
                    408 | 429 | 500.. => {
                        Err((format!("the storage answered {code} {reason}"), asked))
                    }
                    300..=399 => Ok(Err(access(format!(
                        "{}: the bucket is at another endpoint or region ({code}): {reason}; check --endpoint and --region",
                        self.name
                    )))),
                    _ => Ok(Err(access(format!(
                        "{}: request refused ({code}): {reason}",
                        self.name
                    )))),
                };
            }
            Err(e) => return Err((e.to_string(), None)),
        };
        let expected = resp
            .header("content-length")
            .and_then(|v| v.parse::<u64>().ok());
        if let Some(len) = expected.filter(|len| *len > limit as u64) {
            return Ok(Err(ArchiveError::malformed(format!(
                "{what} has {len} bytes, more than the limit of {limit}"
            ))));
        }
        let mut buf = Vec::with_capacity(expected.unwrap_or(0) as usize);
        if let Err(e) = resp
            .into_reader()
            .take(limit as u64 + 1)
            .read_to_end(&mut buf)
        {
            return Err((format!("the download was cut: {e}"), None));
        }
        if buf.len() > limit {
            return Ok(Err(ArchiveError::malformed(format!(
                "{what} grew beyond the limit of {limit}"
            ))));
        }
        if expected.is_some_and(|len| len != buf.len() as u64) {
            return Err((
                format!("the download was cut after {} bytes", buf.len()),
                None,
            ));
        }
        Ok(Ok(Some(buf)))
    }

    fn list_page(
        &self,
        prefix: &str,
        token: Option<&str>,
        max: u32,
        patience: Duration,
    ) -> Result<(Vec<String>, Option<String>)> {
        let mut query = vec![
            ("list-type".to_string(), "2".to_string()),
            ("prefix".to_string(), self.full_key(prefix)),
            ("max-keys".to_string(), max.to_string()),
        ];
        if let Some(t) = token {
            query.push(("continuation-token".into(), t.to_string()));
        }
        let started = Instant::now();
        let body = loop {
            let bytes = self
                .fetch("/", &query, 64 << 20, patience, "a listing")?
                .ok_or_else(|| {
                    access(format!(
                        "{}: the bucket {} does not exist",
                        self.name, self.bucket
                    ))
                })?;
            let body = String::from_utf8_lossy(&bytes).into_owned();
            // A server that gives no length can cut a listing unnoticed.
            if xml_is_whole(&body) {
                break body;
            }
            if started.elapsed() > patience {
                return Err(access(format!("{}: a listing is cut", self.name)));
            }
            std::thread::sleep(jitter(Duration::from_secs(1)));
        };
        let mut keys = Vec::new();
        for item in xml_all(&body, "Contents") {
            if let Some(k) = xml_text(item, "Key") {
                keys.push(k);
            }
        }
        let truncated = xml_text(&body, "IsTruncated").as_deref() == Some("true");
        let next = if truncated {
            Some(xml_text(&body, "NextContinuationToken").ok_or_else(|| {
                access(format!(
                    "{}: a truncated listing has no continuation token",
                    self.name
                ))
            })?)
        } else {
            None
        };
        Ok((keys, next))
    }
}

impl Source for S3Source {
    fn name(&self) -> &str {
        &self.name
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>> {
        check_key(prefix)?;
        let prefix = if prefix.ends_with('/') {
            prefix.to_string()
        } else {
            format!("{prefix}/")
        };
        let strip = self.full_key("");
        let strip = if self.prefix.is_empty() {
            String::new()
        } else {
            strip
        };
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let (keys, next) = self.list_page(&prefix, token.as_deref(), 1000, self.patience)?;
            for key in keys {
                let Some(rel) = key.strip_prefix(&strip) else {
                    continue;
                };
                let Some(rest) = rel.strip_prefix(&prefix) else {
                    continue;
                };
                // Only direct children, as a directory listing gives; and
                // never temporary keys of a writer.
                if rest.is_empty() || rest.contains('/') || rest.starts_with('.') {
                    continue;
                }
                out.push(rel.to_string());
            }
            match next {
                Some(t) => token = Some(t),
                None => break,
            }
        }
        out.sort();
        out.dedup();
        Ok(out)
    }

    fn get(&self, key: &str, limit: usize) -> Result<Option<Vec<u8>>> {
        check_key(key)?;
        self.fetch(
            &format!("/{}", self.full_key(key)),
            &[],
            limit,
            self.patience,
            &format!("object {key}"),
        )
    }

    fn parallel(&self) -> usize {
        PARALLEL
    }
}

/// Requests at the same time: each one waits for the network, not for work.
const PARALLEL: usize = 16;

/// The most time between two tries.
const MAX_PAUSE: Duration = Duration::from_secs(60);

/// Between half and all of `pause`, so that many readers do not return at
/// the same moment.
fn jitter(pause: Duration) -> Duration {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    pause.mul_f64(0.5 + f64::from(nanos % 1000) / 2000.0)
}

/// True when the first element of `xml` is closed at its end.
fn xml_is_whole(xml: &str) -> bool {
    let root = xml.match_indices('<').find_map(|(i, _)| {
        let rest = &xml[i + 1..];
        let name: &str = rest
            .split(|c: char| c.is_whitespace() || c == '>' || c == '/')
            .next()?;
        name.starts_with(|c: char| c.is_ascii_alphabetic())
            .then_some(name)
    });
    root.is_some_and(|name| xml.trim_end().ends_with(&format!("</{name}>")))
}

fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("HMAC takes any key length");
    mac.update(data);
    mac.finalize().into_bytes().to_vec()
}

/// RFC 3986 encoding as signature version 4 wants it; `/` stays in paths.
fn uri_encode(s: &str, encode_slash: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b'/' if !encode_slash => out.push('/'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// `(YYYYMMDD, YYYYMMDDTHHMMSSZ)` for Unix seconds.
fn amz_dates(secs: u64) -> (String, String) {
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    let date = format!("{y:04}{m:02}{d:02}");
    let stamp = format!(
        "{date}T{:02}{:02}{:02}Z",
        rem / 3600,
        (rem / 60) % 60,
        rem % 60
    );
    (date, stamp)
}

/// Every `<tag>...</tag>` body in `xml`.
fn xml_all<'a>(xml: &'a str, tag: &str) -> Vec<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(i) = rest.find(&open) {
        let after = &rest[i + open.len()..];
        let Some(j) = after.find(&close) else { break };
        out.push(&after[..j]);
        rest = &after[j + close.len()..];
    }
    out
}

/// The unescaped text of the first `<tag>` in `xml`.
fn xml_text(xml: &str, tag: &str) -> Option<String> {
    xml_all(xml, tag).first().map(|t| {
        t.replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&amp;", "&")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(amz_dates(0).1, "19700101T000000Z");
        // 2013-05-24T00:00:00Z, the date of the AWS examples.
        assert_eq!(amz_dates(1369353600).1, "20130524T000000Z");
        assert_eq!(amz_dates(1709210096).1, "20240229T123456Z");
    }

    #[test]
    fn signing_key_matches_the_aws_example() {
        // From the signature version 4 documentation.
        let k_date = hmac(b"AWS4wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY", b"20120215");
        let k_region = hmac(&k_date, b"us-east-1");
        let k_service = hmac(&k_region, b"iam");
        let k_signing = hmac(&k_service, b"aws4_request");
        assert_eq!(
            hex::encode(k_signing),
            "f4780e2d9f65fa895f9c67b32ce1baf0b0d8a43505a000a1a9e090d414db404d"
        );
    }

    #[test]
    fn a_cut_listing_is_seen() {
        let whole = "<?xml version=\"1.0\"?>\n<ListBucketResult xmlns=\"x\"><Name>b</Name></ListBucketResult>\n";
        assert!(xml_is_whole(whole));
        assert!(!xml_is_whole(&whole[..whole.len() - 8]));
        assert!(!xml_is_whole(""));
    }

    #[test]
    fn xml() {
        let x = "<R><Contents><Key>a&amp;b</Key></Contents><Contents><Key>c</Key></Contents><IsTruncated>false</IsTruncated></R>";
        let keys: Vec<_> = xml_all(x, "Contents")
            .into_iter()
            .filter_map(|c| xml_text(c, "Key"))
            .collect();
        assert_eq!(keys, vec!["a&b", "c"]);
    }
}
